//! Non-destructive qualification of proposed Harbor `follows` alignments.
//!
//! Copies the consumer flake into an isolated temporary directory, applies the
//! proposed minimal `follows` edits there, runs `nix flake lock`, compares
//! `drvPath` values for the consumer's `packages`, `checks`, and `devShells`,
//! and runs `nix flake check` (`--no-build` in `eval` mode, full build in
//! `check` mode). The consumer repository is never modified.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::align::read_json;
use crate::flake_nix::FlakeNixInfo;
use crate::lock_graph::{AnalyzeOptions, LockGraphReport, analyze_lock_value};

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".direnv",
    ".nix-results",
    ".ruff_cache",
    ".work",
    "node_modules",
    "target",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QualifyMode {
    /// Evaluate affected packages, checks, and devShells (`drvPath` diff) and
    /// run `nix flake check --no-build`.
    Eval,
    /// Evaluate `drvPath` diff and run full `nix flake check` (builds checks).
    Check,
}

impl std::fmt::Display for QualifyMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Eval => f.write_str("eval"),
            Self::Check => f.write_str("check"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct QualifyOptions {
    pub consumer_dir: PathBuf,
    pub mode: QualifyMode,
    pub system: String,
    pub attrs: Vec<String>,
    pub components: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandOutcome {
    pub ok: bool,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlakeCheckOutcome {
    pub ran: bool,
    pub no_build: bool,
    pub ok: bool,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatedOutput {
    pub ok: bool,
    #[serde(rename = "drvPath")]
    pub drv_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputDrvChange {
    pub attr: String,
    pub before_drv_path: Option<String>,
    pub after_drv_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputStatusEntry {
    pub attr: String,
    pub drv_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct OutputComparison {
    pub evaluated: usize,
    pub unchanged: usize,
    pub changed: Vec<OutputDrvChange>,
    pub regressed: Vec<OutputStatusEntry>,
    pub fixed: Vec<OutputStatusEntry>,
    pub added: Vec<OutputStatusEntry>,
    pub removed: Vec<OutputStatusEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnexpectedRootChange {
    pub input: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QualificationReport {
    pub mode: QualifyMode,
    pub system: String,
    pub status: String,
    pub safe_to_recommend: bool,
    pub applied_suggestions: Vec<String>,
    pub lock_update: CommandOutcome,
    pub before_component_revisions: BTreeMap<String, usize>,
    pub after_component_revisions: BTreeMap<String, usize>,
    pub unexpected_root_changes: Vec<UnexpectedRootChange>,
    pub outputs: OutputComparison,
    pub flake_check: FlakeCheckOutcome,
    pub notes: Vec<String>,
}

/// Abstract Nix execution backend so qualification logic can be tested both
/// with mocked runners and with the real `nix` CLI.
pub trait NixRunner {
    fn flake_lock(&self, work_dir: &Path) -> Result<CommandOutcome>;
    fn eval_outputs(
        &self,
        work_dir: &Path,
        system: &str,
        attrs: &[String],
    ) -> Result<Result<BTreeMap<String, EvaluatedOutput>, String>>;
    fn flake_check(&self, work_dir: &Path, system: &str, no_build: bool) -> Result<CommandOutcome>;
}

/// Real `nix` CLI runner operating on `path:<work_dir>`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemNixRunner;

impl NixRunner for SystemNixRunner {
    fn flake_lock(&self, work_dir: &Path) -> Result<CommandOutcome> {
        let flake_ref = format!("path:{}", work_dir.display());
        let output = Command::new("nix")
            .args(["flake", "lock", &flake_ref])
            .current_dir(work_dir)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("run nix flake lock in {}", work_dir.display()))?;
        Ok(CommandOutcome {
            ok: output.status.success(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }

    fn eval_outputs(
        &self,
        work_dir: &Path,
        system: &str,
        attrs: &[String],
    ) -> Result<Result<BTreeMap<String, EvaluatedOutput>, String>> {
        let expr = build_eval_expr(work_dir, system, attrs);
        let output = Command::new("nix")
            .args(["eval", "--json", "--impure", "--expr", &expr])
            .current_dir(work_dir)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("run nix eval in {}", work_dir.display()))?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Ok(Err(err));
        }

        let parsed: BTreeMap<String, BTreeMap<String, EvaluatedOutput>> =
            serde_json::from_slice(&output.stdout).context("parse nix eval output JSON")?;
        let mut flat = BTreeMap::new();
        for (category, entries) in parsed {
            for (name, val) in entries {
                flat.insert(format!("{category}.{name}"), val);
            }
        }
        Ok(Ok(flat))
    }

    fn flake_check(&self, work_dir: &Path, system: &str, no_build: bool) -> Result<CommandOutcome> {
        let flake_ref = format!("path:{}", work_dir.display());
        let mut args = vec!["flake", "check"];
        if system != default_nix_system() {
            args.push("--system");
            args.push(system);
        }
        if no_build {
            args.push("--no-build");
        }
        args.push(&flake_ref);
        let output = Command::new("nix")
            .args(&args)
            .current_dir(work_dir)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("run nix flake check in {}", work_dir.display()))?;
        Ok(CommandOutcome {
            ok: output.status.success(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

/// Detect the current host's Nix system triple (e.g. `x86_64-linux`).
#[must_use]
pub fn default_nix_system() -> String {
    let arch = std::env::consts::ARCH;
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    format!("{arch}-{os}")
}

/// Run non-destructive qualification for `report`'s proposed suggestions using
/// the real system `nix` binary.
pub fn qualify_report(
    report: &LockGraphReport,
    options: &QualifyOptions,
) -> Result<QualificationReport> {
    qualify_report_with_runner(report, options, &SystemNixRunner)
}

/// Run non-destructive qualification with a caller-supplied [`NixRunner`].
#[allow(clippy::too_many_lines)]
pub fn qualify_report_with_runner<R: NixRunner>(
    report: &LockGraphReport,
    options: &QualifyOptions,
    runner: &R,
) -> Result<QualificationReport> {
    let before_component_revisions = component_rev_counts(report);

    let applicable: Vec<_> = report
        .suggestions
        .iter()
        .filter(|s| {
            s.compatible_with_flake_nix && !s.flake_nix_placement.requires_removing_url_override
        })
        .collect();

    if applicable.is_empty() {
        let unresolved_accidental = report.summary.accidental_divergences > 0;
        let (status, safe_to_recommend, note) = if unresolved_accidental {
            (
                "unqualified_incompatible_suggestions",
                false,
                "Accidental divergences remain, but no automatic flake.nix-compatible follows suggestions could be applied without manual edits.",
            )
        } else {
            (
                "not_needed",
                true,
                "No compatible automatic follows suggestions to qualify.",
            )
        };
        return Ok(QualificationReport {
            mode: options.mode,
            system: options.system.clone(),
            status: status.to_owned(),
            safe_to_recommend,
            applied_suggestions: Vec::new(),
            lock_update: CommandOutcome {
                ok: !unresolved_accidental,
                stderr: String::new(),
            },
            before_component_revisions: before_component_revisions.clone(),
            after_component_revisions: before_component_revisions,
            unexpected_root_changes: Vec::new(),
            outputs: OutputComparison::default(),
            flake_check: FlakeCheckOutcome {
                ran: false,
                no_build: options.mode == QualifyMode::Eval,
                ok: !unresolved_accidental,
                stderr: String::new(),
            },
            notes: vec![note.to_owned()],
        });
    }

    let Some(selected_flake) = report.flake_path.as_deref() else {
        bail!(
            "qualification requires an analyzed flake.nix (re-run without --no-flake or pass --flake <path>)"
        );
    };
    let source_flake_path = PathBuf::from(selected_flake);
    if !source_flake_path.is_file() {
        bail!(
            "qualification requires flake.nix: {} not found",
            source_flake_path.display()
        );
    }
    let flake_parent = source_flake_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canonical_flake_dir = fs::canonicalize(flake_parent)
        .with_context(|| format!("resolve directory for {}", source_flake_path.display()))?;
    let canonical_consumer_dir = fs::canonicalize(&options.consumer_dir).with_context(|| {
        format!(
            "resolve consumer directory {}",
            options.consumer_dir.display()
        )
    })?;
    if canonical_flake_dir != canonical_consumer_dir {
        bail!(
            "qualification requires the selected flake ({}) to reside in the same directory as flake.lock ({}) so relative imports remain valid",
            source_flake_path.display(),
            options.consumer_dir.display()
        );
    }
    let source_lock_path = PathBuf::from(&report.lock_path);
    if !source_lock_path.is_file() {
        bail!(
            "qualification requires flake.lock: {} not found",
            source_lock_path.display()
        );
    }

    let temp = tempfile::Builder::new()
        .prefix("harbor-qualify-")
        .tempdir()
        .context("create temporary qualification directory")?;
    let work_dir = temp.path().join("work");
    materialize_isolated_copy(&options.consumer_dir, &work_dir)?;

    // Materialize the explicitly analyzed flake and lockfile as private
    // regular files inside `work_dir` so `--flake` overrides are honored and
    // symlinked files can never be mutated through the isolated copy.
    let work_flake_path = work_dir.join("flake.nix");
    let work_lock_path = work_dir.join("flake.lock");
    materialize_regular_file(&source_flake_path, &work_flake_path)?;
    materialize_regular_file(&source_lock_path, &work_lock_path)?;

    let before_lock = read_json(&work_lock_path)?;
    let before_root_pins = root_input_pins(&before_lock);
    // 1. Baseline evaluation on the untouched isolated copy.
    let baseline_outputs = match runner.eval_outputs(&work_dir, &options.system, &options.attrs)? {
        Ok(outputs) => outputs,
        Err(stderr) => {
            return Ok(QualificationReport {
                mode: options.mode,
                system: options.system.clone(),
                status: "baseline_eval_failed".to_owned(),
                safe_to_recommend: false,
                applied_suggestions: Vec::new(),
                lock_update: CommandOutcome {
                    ok: false,
                    stderr: String::new(),
                },
                before_component_revisions: before_component_revisions.clone(),
                after_component_revisions: before_component_revisions,
                unexpected_root_changes: Vec::new(),
                outputs: OutputComparison::default(),
                flake_check: FlakeCheckOutcome {
                    ran: false,
                    no_build: options.mode == QualifyMode::Eval,
                    ok: false,
                    stderr,
                },
                notes: vec![
                    "Baseline flake evaluation failed before applying any alignment changes."
                        .to_owned(),
                ],
            });
        }
    };

    // 2. Patch `<temp>/work/flake.nix` with the proposed minimal follows edits.
    let flake_text = fs::read_to_string(&work_flake_path)
        .with_context(|| format!("read {}", work_flake_path.display()))?;
    let flake_info = FlakeNixInfo::parse(&flake_text);
    let edits: Vec<(Vec<String>, String)> = applicable
        .iter()
        .map(|s| (s.path.clone(), s.follow_target.clone()))
        .collect();
    let applied_suggestions: Vec<String> = applicable.iter().map(|s| s.nix_expr.clone()).collect();
    let patched_flake = flake_info.apply_follows(&edits)?;
    write_detached_regular_file(&work_flake_path, patched_flake.as_bytes())
        .with_context(|| format!("write patched {}", work_flake_path.display()))?;
    // 3. Re-lock inside the isolated copy.
    let lock_update = runner.flake_lock(&work_dir)?;
    if !lock_update.ok {
        return Ok(QualificationReport {
            mode: options.mode,
            system: options.system.clone(),
            status: "lock_failed".to_owned(),
            safe_to_recommend: false,
            applied_suggestions,
            lock_update,
            before_component_revisions: before_component_revisions.clone(),
            after_component_revisions: before_component_revisions,
            unexpected_root_changes: Vec::new(),
            outputs: OutputComparison::default(),
            flake_check: FlakeCheckOutcome {
                ran: false,
                no_build: options.mode == QualifyMode::Eval,
                ok: false,
                stderr: String::new(),
            },
            notes: vec![
                "nix flake lock failed on the proposed follows alignment; do not apply without resolving the lock error."
                    .to_owned(),
            ],
        });
    }

    // 4. Inspect the updated lockfile to verify revision reduction and detect
    // any unintended root input drift.
    let after_lock_path = work_dir.join("flake.lock");
    let after_lock = read_json(&after_lock_path)?;
    let after_root_pins = root_input_pins(&after_lock);
    let unexpected_root_changes = diff_root_pins(&before_root_pins, &after_root_pins);

    let after_flake_info = FlakeNixInfo::parse(&patched_flake);
    let after_analyze_opts = AnalyzeOptions {
        lock_path: after_lock_path,
        flake_path: Some(work_flake_path),
        components: options.components.clone(),
        only_divergent: false,
        include_intentional: false,
    };
    let after_report =
        analyze_lock_value(&after_lock, Some(&after_flake_info), &after_analyze_opts)?;
    let after_component_revisions = component_rev_counts(&after_report);
    let remaining_accidental = after_report.summary.accidental_divergences;
    let skipped_incompatible = report.suggestions.len().saturating_sub(applicable.len());
    // 5. Evaluate aligned outputs and compare drvPaths against baseline.
    let aligned_outputs = match runner.eval_outputs(&work_dir, &options.system, &options.attrs)? {
        Ok(outputs) => outputs,
        Err(stderr) => {
            return Ok(QualificationReport {
                mode: options.mode,
                system: options.system.clone(),
                status: "aligned_eval_failed".to_owned(),
                safe_to_recommend: false,
                applied_suggestions,
                lock_update,
                before_component_revisions,
                after_component_revisions,
                unexpected_root_changes,
                outputs: OutputComparison::default(),
                flake_check: FlakeCheckOutcome {
                    ran: false,
                    no_build: options.mode == QualifyMode::Eval,
                    ok: false,
                    stderr,
                },
                notes: vec![
                    "Aligned flake failed evaluation; proposed alignment is NOT safe to recommend."
                        .to_owned(),
                ],
            });
        }
    };

    let comparison = compare_outputs(&baseline_outputs, &aligned_outputs);

    // 6. Run `nix flake check` (`--no-build` in `eval` mode, full in `check` mode).
    let no_build = options.mode == QualifyMode::Eval;
    let check_res = runner.flake_check(&work_dir, &options.system, no_build)?;
    let flake_check = FlakeCheckOutcome {
        ran: true,
        no_build,
        ok: check_res.ok,
        stderr: check_res.stderr,
    };

    let mut notes = Vec::new();
    if !unexpected_root_changes.is_empty() {
        notes.push(format!(
            "{} root input pin(s) unexpectedly changed during relock; inspect unexpected_root_changes.",
            unexpected_root_changes.len()
        ));
    }

    let (status, safe_to_recommend) = if !comparison.regressed.is_empty()
        || !comparison.removed.is_empty()
        || !flake_check.ok
    {
        if !comparison.removed.is_empty() {
            notes.push(format!(
                "Alignment removed {} previously evaluated output(s); NOT safe to recommend.",
                comparison.removed.len()
            ));
        }
        if !comparison.regressed.is_empty() || !flake_check.ok {
            notes.push(
                "Alignment introduced evaluation or check failures; NOT safe to recommend."
                    .to_owned(),
            );
        }
        ("check_failed".to_owned(), false)
    } else if !unexpected_root_changes.is_empty() {
        ("unexpected_root_drift".to_owned(), false)
    } else if remaining_accidental > 0 {
        if skipped_incompatible > 0 {
            notes.push(format!(
                "Applied {} of {} suggestion(s) ({skipped_incompatible} incompatible with automatic flake.nix editing), leaving {remaining_accidental} unresolved accidental divergence(s); manual edits are required before recommending.",
                applicable.len(),
                report.suggestions.len(),
            ));
        } else {
            notes.push(format!(
                "{remaining_accidental} accidental divergence(s) remained after relocking; alignment is incomplete and NOT safe to recommend."
            ));
        }
        ("unresolved_accidental_drift".to_owned(), false)
    } else if comparison.changed.is_empty() && comparison.removed.is_empty() {
        notes.push(
            "All evaluated packages, checks, and devShells kept identical drvPath values; alignment eliminates redundant lock nodes without triggering rebuilds."
                .to_owned(),
        );
        ("passed_no_drv_change".to_owned(), true)
    } else if options.mode == QualifyMode::Check {
        notes.push(format!(
            "{} derivation(s) changed drvPath and full `nix flake check` succeeded.",
            comparison.changed.len()
        ));
        ("passed_check_with_drv_changes".to_owned(), true)
    } else {
        notes.push(format!(
            "Evaluated cleanly, but {} derivation(s) changed drvPath; run `--qualify-mode check` to build and verify checks before recommending.",
            comparison.changed.len()
        ));
        ("passed_eval_with_drv_changes".to_owned(), false)
    };

    Ok(QualificationReport {
        mode: options.mode,
        system: options.system.clone(),
        status,
        safe_to_recommend,
        applied_suggestions,
        lock_update,
        before_component_revisions,
        after_component_revisions,
        unexpected_root_changes,
        outputs: comparison,
        flake_check,
        notes,
    })
}

fn component_rev_counts(report: &LockGraphReport) -> BTreeMap<String, usize> {
    report
        .components
        .iter()
        .map(|c| (c.component.clone(), c.distinct_revisions))
        .collect()
}

fn root_input_pins(lock: &Value) -> BTreeMap<String, String> {
    let mut pins = BTreeMap::new();
    let root_key = lock.get("root").and_then(Value::as_str).unwrap_or("root");
    let Some(nodes) = lock.get("nodes").and_then(Value::as_object) else {
        return pins;
    };
    let Some(root_inputs) = nodes
        .get(root_key)
        .and_then(|n| n.get("inputs"))
        .and_then(Value::as_object)
    else {
        return pins;
    };
    for (name, edge) in root_inputs {
        let resolved_key = if let Some(node_key) = edge.as_str() {
            Some(node_key.to_owned())
        } else if let Some(follows_arr) = edge.as_array() {
            crate::lock_graph::resolve_follows_array(nodes, root_key, follows_arr)
        } else {
            None
        };
        let Some(node_key) = resolved_key else {
            continue;
        };
        let Some(locked) = nodes
            .get(&node_key)
            .and_then(|n| n.get("locked"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        if let Some(pin) = locked
            .get("rev")
            .and_then(Value::as_str)
            .or_else(|| locked.get("narHash").and_then(Value::as_str))
        {
            pins.insert(name.clone(), pin.to_owned());
        }
    }
    pins
}

fn diff_root_pins(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Vec<UnexpectedRootChange> {
    let mut changes = Vec::new();
    for (input, old_pin) in before {
        if let Some(new_pin) = after.get(input)
            && new_pin != old_pin
        {
            changes.push(UnexpectedRootChange {
                input: input.clone(),
                before: old_pin.clone(),
                after: new_pin.clone(),
            });
        }
    }
    changes
}

fn compare_outputs(
    before: &BTreeMap<String, EvaluatedOutput>,
    after: &BTreeMap<String, EvaluatedOutput>,
) -> OutputComparison {
    let mut all_keys: BTreeSet<&String> = before.keys().collect();
    all_keys.extend(after.keys());

    let mut cmp = OutputComparison {
        evaluated: all_keys.len(),
        ..OutputComparison::default()
    };

    for attr in all_keys {
        match (before.get(attr), after.get(attr)) {
            (Some(b), Some(a)) => match (b.ok, a.ok) {
                (true, true) => {
                    if b.drv_path == a.drv_path {
                        cmp.unchanged += 1;
                    } else {
                        cmp.changed.push(OutputDrvChange {
                            attr: attr.clone(),
                            before_drv_path: b.drv_path.clone(),
                            after_drv_path: a.drv_path.clone(),
                        });
                    }
                }
                (true, false) => {
                    cmp.regressed.push(OutputStatusEntry {
                        attr: attr.clone(),
                        drv_path: b.drv_path.clone(),
                    });
                }
                (false, true) => {
                    cmp.fixed.push(OutputStatusEntry {
                        attr: attr.clone(),
                        drv_path: a.drv_path.clone(),
                    });
                }
                (false, false) => {
                    cmp.unchanged += 1;
                }
            },
            (None, Some(a)) => {
                cmp.added.push(OutputStatusEntry {
                    attr: attr.clone(),
                    drv_path: a.drv_path.clone(),
                });
            }
            (Some(b), None) => {
                cmp.removed.push(OutputStatusEntry {
                    attr: attr.clone(),
                    drv_path: b.drv_path.clone(),
                });
            }
            (None, None) => {}
        }
    }

    cmp
}

fn build_eval_expr(work_dir: &Path, system: &str, attrs: &[String]) -> String {
    let escaped_path = crate::flake_nix::escape_nix_string(&work_dir.display().to_string());
    let escaped_sys = crate::flake_nix::escape_nix_string(system);
    let filter_list = if attrs.is_empty() {
        "null".to_owned()
    } else {
        let quoted: Vec<String> = attrs
            .iter()
            .map(|a| format!("\"{}\"", crate::flake_nix::escape_nix_string(a)))
            .collect();
        format!("[ {} ]", quoted.join(" "))
    };

    format!(
        r#"let
  outputs = builtins.getFlake "path:{escaped_path}";
  sys = "{escaped_sys}";
  wanted = {filter_list};
  keep = cat: name: wanted == null || builtins.elem "${{cat}}.${{name}}" wanted;
  inspect = cat: let
    catTry = builtins.tryEval ((outputs.${{cat}} or {{}}).${{sys}} or {{}});
    raw = if catTry.success && builtins.isAttrs catTry.value then catTry.value else {{}};
    names = builtins.filter (keep cat) (builtins.attrNames raw);
  in builtins.listToAttrs (map (name: {{
    inherit name;
    value = let
      r = builtins.tryEval (
        let v = raw.${{name}};
        in if builtins.isAttrs v && v ? drvPath then v.drvPath else null
      );
    in if r.success then {{ ok = true; drvPath = r.value; }} else {{ ok = false; drvPath = null; }};
  }}) names);
in {{
  packages = inspect "packages";
  checks = inspect "checks";
  devShells = inspect "devShells";
}}"#
    )
}

/// Materialize an isolated copy of `source_dir` into `dest_dir` without
/// touching or modifying anything in `source_dir`.
pub fn materialize_isolated_copy(source_dir: &Path, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)
        .with_context(|| format!("create isolated copy dir {}", dest_dir.display()))?;

    // Prefer `git ls-files -z --recurse-submodules` when inside a git checkout
    // so multi-GB build/cache artifacts (target, .direnv, etc.) are skipped.
    if source_dir.join(".git").exists()
        && let Some(rel_paths) = git_tracked_files(source_dir)
    {
        for rel in rel_paths {
            let src = source_dir.join(&rel);
            let dst = dest_dir.join(&rel);
            if src.symlink_metadata().is_err() {
                continue;
            }
            copy_entry(&src, &dst)?;
        }
        // Ensure flake.nix and flake.lock are present as private regular
        // files even if untracked or symlinked in the consumer checkout.
        for essential in ["flake.nix", "flake.lock"] {
            let src = source_dir.join(essential);
            let dst = dest_dir.join(essential);
            if src.is_file() {
                materialize_regular_file(&src, &dst)?;
            }
        }
        return Ok(());
    }

    copy_dir_filtered(source_dir, dest_dir)?;
    for essential in ["flake.nix", "flake.lock"] {
        let src = source_dir.join(essential);
        let dst = dest_dir.join(essential);
        if src.is_file() {
            materialize_regular_file(&src, &dst)?;
        }
    }
    Ok(())
}

fn materialize_regular_file(src: &Path, dst: &Path) -> Result<()> {
    let bytes = fs::read(src).with_context(|| format!("read {}", src.display()))?;
    write_detached_regular_file(dst, &bytes)
}

fn write_detached_regular_file(dst: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).with_context(|| format!("mkdir {}", parent.display()))?;
    }
    if fs::symlink_metadata(dst).is_ok() {
        fs::remove_file(dst)
            .with_context(|| format!("detach existing {} before write", dst.display()))?;
    }
    fs::write(dst, bytes).with_context(|| format!("write {}", dst.display()))?;
    Ok(())
}

fn git_tracked_files(dir: &Path) -> Option<Vec<PathBuf>> {
    let output = Command::new("git")
        .args(["ls-files", "-z", "--recurse-submodules"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut paths = Vec::new();
    for slice in output.stdout.split(|b| *b == 0) {
        if slice.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(slice);
        paths.push(PathBuf::from(s.as_ref()));
    }
    Some(paths)
}

fn copy_dir_filtered(src_dir: &Path, dst_dir: &Path) -> Result<()> {
    for entry in fs::read_dir(src_dir).with_context(|| format!("read {}", src_dir.display()))? {
        let entry = entry.with_context(|| format!("read entry in {}", src_dir.display()))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if SKIP_DIRS.contains(&name_str.as_ref())
            || name_str == "result"
            || name_str.starts_with("result-")
        {
            continue;
        }
        let src = entry.path();
        let dst = dst_dir.join(&name);
        let meta = fs::symlink_metadata(&src).with_context(|| format!("stat {}", src.display()))?;
        if meta.file_type().is_dir() {
            fs::create_dir_all(&dst).with_context(|| format!("mkdir {}", dst.display()))?;
            copy_dir_filtered(&src, &dst)?;
        } else {
            copy_entry(&src, &dst)?;
        }
    }
    Ok(())
}

fn copy_entry(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).with_context(|| format!("mkdir {}", parent.display()))?;
    }
    let meta = fs::symlink_metadata(src).with_context(|| format!("stat {}", src.display()))?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src).with_context(|| format!("readlink {}", src.display()))?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, dst)
                .with_context(|| format!("symlink {}", dst.display()))?;
        }
        #[cfg(not(unix))]
        {
            let _ = target;
            fs::copy(src, dst).with_context(|| format!("copy {}", src.display()))?;
        }
    } else if meta.file_type().is_file() {
        fs::copy(src, dst)
            .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
    }
    Ok(())
}
