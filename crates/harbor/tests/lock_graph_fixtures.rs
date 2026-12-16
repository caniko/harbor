//! Fixture and qualification tests for the consumer lock-graph diagnostic.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use harbor_cli::flake_nix::FlakeNixInfo;
use harbor_cli::lock_graph::{
    AnalyzeOptions, Classification, SCHEMA_VERSION, analyze_lock_file, format_human,
    resolve_target_paths,
};
use harbor_cli::qualify::{
    CommandOutcome, EvaluatedOutput, NixRunner, QualifyMode, QualifyOptions,
    qualify_report_with_runner,
};
use tempfile::TempDir;

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn analyze_fixture(
    name: &str,
    include_intentional: bool,
) -> harbor_cli::lock_graph::LockGraphReport {
    let dir = fixture_dir(name);
    let (lock_path, flake_path) = resolve_target_paths(&dir, None, false).unwrap();
    let options = AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional,
    };
    analyze_lock_file(&options).unwrap()
}

#[test]
fn diamond_divergence_traces_all_revs_and_subsumes_nested_harbor_inputs() {
    let report = analyze_fixture("diamond_divergence", false);
    assert_eq!(report.schema_version, SCHEMA_VERSION);
    assert!(!report.summary.clean);
    assert_eq!(report.summary.harbor_rs_revisions, 5);
    assert_eq!(report.summary.harbor_meta_revisions, 3);
    assert_eq!(report.summary.divergent_components, 3);
    assert_eq!(report.summary.intentional_isolations, 0);

    // Every divergent harbor-meta / harbor-android sits underneath a divergent
    // harbor-rs, so only 4 minimal harbor-rs follows suggestions are needed!
    let exprs: Vec<&str> = report
        .suggestions
        .iter()
        .map(|s| s.nix_expr.as_str())
        .collect();
    assert_eq!(
        exprs,
        vec![
            "inputs.framework-b.inputs.harbor-rs.follows = \"harbor-rs\";",
            "inputs.framework-b.inputs.sub-lib.inputs.framework-b.inputs.harbor-rs.follows = \"harbor-rs\";",
            "inputs.framework-b.inputs.sub-lib.inputs.harbor-rs.follows = \"harbor-rs\";",
            "inputs.service-a.inputs.harbor-rs.follows = \"harbor-rs\";",
        ]
    );
    assert!(
        report
            .suggestions
            .iter()
            .all(|s| s.compatible_with_flake_nix)
    );

    // Verify prefix subsumption captured nested harbor-meta and harbor-android.
    let service_a = report
        .suggestions
        .iter()
        .find(|s| s.path_display == "service-a/harbor-rs")
        .unwrap();
    assert_eq!(service_a.flake_nix_placement.container, "inputs");
    assert_eq!(
        service_a.flake_nix_placement.snippet,
        "service-a.inputs.harbor-rs.follows = \"harbor-rs\";"
    );
    assert_eq!(
        service_a.subsumes,
        vec![
            "service-a/harbor-rs/harbor-android",
            "service-a/harbor-rs/harbor-meta",
        ]
    );

    let framework_b = report
        .suggestions
        .iter()
        .find(|s| s.path_display == "framework-b/harbor-rs")
        .unwrap();
    assert_eq!(
        framework_b.flake_nix_placement.container,
        "inputs.framework-b"
    );
    assert_eq!(
        framework_b.flake_nix_placement.snippet,
        "inputs.harbor-rs.follows = \"harbor-rs\";"
    );

    // Verify tool-c's existing follows alias is recorded, not flagged divergent.
    let harbor_rs = report
        .components
        .iter()
        .find(|c| c.component == "harbor-rs")
        .unwrap();
    let root_occ = harbor_rs
        .occurrences
        .iter()
        .find(|o| o.path_display == "harbor-rs")
        .unwrap();
    assert!(root_occ.is_canonical);
    assert_eq!(root_occ.aliased_by, vec!["tool-c/harbor-rs"]);

    // Verify patching flake.nix produces clean, non-conflicting Nix syntax.
    let flake_text =
        fs::read_to_string(fixture_dir("diamond_divergence").join("flake.nix")).unwrap();
    let flake_info = FlakeNixInfo::parse(&flake_text);
    let edits: Vec<_> = report
        .suggestions
        .iter()
        .map(|s| (s.path.clone(), s.follow_target.clone()))
        .collect();
    let patched = flake_info.apply_follows(&edits).unwrap();
    assert!(patched.contains("service-a.inputs.harbor-rs.follows = \"harbor-rs\";"));
    assert!(patched.contains("inputs.harbor-rs.follows = \"harbor-rs\";"));
    assert!(patched.contains("inputs.sub-lib.inputs.harbor-rs.follows = \"harbor-rs\";"));

    // Verify JSON output stability (identical serialization across runs).
    let json_a = serde_json::to_string_pretty(&report).unwrap();
    let json_b =
        serde_json::to_string_pretty(&analyze_fixture("diamond_divergence", false)).unwrap();
    assert_eq!(json_a, json_b);

    let human = format_human(&report);
    assert!(human.contains("5 harbor-rs rev(s), 3 harbor-meta rev(s)"));
    assert!(human.contains("Qualification was not run"));
}

#[test]
fn intentional_pin_separates_all_isolation_signals_from_accidental_drift() {
    let report = analyze_fixture("intentional_pin", false);
    assert!(!report.summary.clean);
    assert_eq!(report.summary.accidental_divergences, 1);
    assert!(report.summary.intentional_isolations >= 6);

    // Default suggestions MUST contain ONLY the single accidental drift.
    assert_eq!(report.suggestions.len(), 1);
    assert_eq!(
        report.suggestions[0].nix_expr,
        "inputs.helper-pkg.inputs.harbor-rs.follows = \"harbor-rs\";"
    );

    // Check every intentional isolation reason code!
    let by_path: BTreeMap<&str, Vec<&str>> = report
        .components
        .iter()
        .flat_map(|c| c.occurrences.iter())
        .map(|o| {
            (
                o.path_display.as_str(),
                o.reasons.iter().map(|r| r.code.as_str()).collect(),
            )
        })
        .collect();

    assert!(by_path["harbor-rs-legacy"].contains(&"multiple_root_pins"));
    assert!(by_path["harbor-rs/harbor-meta"].contains(&"explicit_flake_nix_override"));
    assert!(by_path["ci-runner/harbor-rs"].contains(&"commented_isolation"));
    assert!(by_path["feature-plugin/harbor-rs"].contains(&"non_default_branch_pin"));
    assert!(by_path["legacy-app/rs-harbor-alt"].contains(&"legacy_repo_boundary"));

    let docs_reasons = &by_path["docs-archive/legacy-lib/rs-harbor"];
    assert!(docs_reasons.contains(&"explicit_flake_nix_override"));
    assert!(docs_reasons.contains(&"commented_isolation"));
    assert!(docs_reasons.contains(&"legacy_edge_name"));
    assert!(docs_reasons.contains(&"major_era_mismatch"));

    // With --include-intentional, nested intentional paths appear as opt-in
    // suggestions, and explicit URL overrides are flagged cleanly.
    let opt_in = analyze_fixture("intentional_pin", true);
    assert!(opt_in.skipped_intentional.is_empty());
    let override_sug = opt_in
        .suggestions
        .iter()
        .find(|s| s.path_display == "docs-archive/legacy-lib/rs-harbor")
        .unwrap();
    assert_eq!(
        override_sug.classification,
        Classification::IntentionalIsolation
    );
    assert!(
        override_sug
            .flake_nix_placement
            .requires_removing_url_override
    );
    // Depth-1 root input `harbor-rs-legacy` is still never turned into a nested follows.
    assert!(
        !opt_in
            .suggestions
            .iter()
            .any(|s| s.path_display == "harbor-rs-legacy")
    );
}

#[test]
fn clean_single_rev_graph_resolves_root_aliases_and_reports_clean() {
    let report = analyze_fixture("clean_single_rev", false);
    assert!(report.summary.clean);
    assert_eq!(report.summary.total_harbor_components, 2);
    assert_eq!(report.summary.divergent_components, 0);
    assert_eq!(report.summary.harbor_rs_revisions, 1);
    assert_eq!(report.summary.harbor_meta_revisions, 1);
    assert!(report.suggestions.is_empty());
    assert!(report.skipped_intentional.is_empty());

    let harbor_rs = report
        .components
        .iter()
        .find(|c| c.component == "harbor-rs")
        .unwrap();
    assert_eq!(harbor_rs.canonical.selection_reason, "root_follows_alias");
    assert_eq!(
        harbor_rs.canonical.follow_target.as_deref(),
        Some("harbor-rs")
    );
    assert_eq!(harbor_rs.canonical.path, "core-sdk/harbor-rs");
    assert_eq!(
        harbor_rs.occurrences[0].aliased_by,
        vec!["harbor-rs", "worker/harbor-rs"]
    );
}

// ---------------------------------------------------------------------------
// Non-destructive qualification pipeline tests (mocked NixRunner)
// ---------------------------------------------------------------------------

struct MockNixRunner {
    lock_ok: bool,
    aligned_lock_json: Option<String>,
    eval_calls: AtomicUsize,
    before_outputs: BTreeMap<String, EvaluatedOutput>,
    after_outputs: BTreeMap<String, EvaluatedOutput>,
    check_ok: bool,
}

impl NixRunner for MockNixRunner {
    fn flake_lock(&self, work_dir: &Path) -> Result<CommandOutcome> {
        if self.lock_ok
            && let Some(json) = &self.aligned_lock_json
        {
            fs::write(work_dir.join("flake.lock"), json)?;
        }
        Ok(CommandOutcome {
            ok: self.lock_ok,
            stderr: if self.lock_ok {
                String::new()
            } else {
                "error: simulated lock failure".to_owned()
            },
        })
    }

    fn eval_outputs(
        &self,
        _work_dir: &Path,
        _system: &str,
        _attrs: &[String],
    ) -> Result<std::result::Result<BTreeMap<String, EvaluatedOutput>, String>> {
        let call = self.eval_calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Ok(Ok(self.before_outputs.clone()))
        } else {
            Ok(Ok(self.after_outputs.clone()))
        }
    }

    fn flake_check(
        &self,
        _work_dir: &Path,
        _system: &str,
        _no_build: bool,
    ) -> Result<CommandOutcome> {
        Ok(CommandOutcome {
            ok: self.check_ok,
            stderr: if self.check_ok {
                String::new()
            } else {
                "error: attribute 'mkCheckedArtifact' missing".to_owned()
            },
        })
    }
}

fn copy_fixture_to_temp(name: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let src = fixture_dir(name);
    fs::copy(src.join("flake.nix"), tmp.path().join("flake.nix")).unwrap();
    fs::copy(src.join("flake.lock"), tmp.path().join("flake.lock")).unwrap();
    tmp
}

fn single_output(drv: &str, ok: bool) -> BTreeMap<String, EvaluatedOutput> {
    let mut map = BTreeMap::new();
    map.insert(
        "packages.default".to_owned(),
        EvaluatedOutput {
            ok,
            drv_path: ok.then(|| drv.to_owned()),
        },
    );
    map
}

#[test]
fn qualification_passes_without_drv_change_and_leaves_consumer_untouched() {
    let consumer = copy_fixture_to_temp("diamond_divergence");
    let before_nix = fs::read(consumer.path().join("flake.nix")).unwrap();
    let before_lock = fs::read(consumer.path().join("flake.lock")).unwrap();

    let (lock_path, flake_path) = resolve_target_paths(consumer.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();

    let clean_lock =
        fs::read_to_string(fixture_dir("clean_single_rev").join("flake.lock")).unwrap();
    let runner = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: Some(clean_lock),
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/aaa-app.drv", true),
        after_outputs: single_output("/nix/store/aaa-app.drv", true),
        check_ok: true,
    };

    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner,
    )
    .unwrap();

    assert_eq!(qual.status, "passed_no_drv_change");
    assert!(qual.safe_to_recommend);
    assert_eq!(qual.outputs.unchanged, 1);
    assert_eq!(qual.outputs.changed, Vec::new());
    assert_eq!(qual.before_component_revisions.get("harbor-rs"), Some(&5));
    assert_eq!(qual.after_component_revisions.get("harbor-rs"), Some(&1));

    // Consumer files MUST remain byte-for-byte identical.
    assert_eq!(
        fs::read(consumer.path().join("flake.nix")).unwrap(),
        before_nix
    );
    assert_eq!(
        fs::read(consumer.path().join("flake.lock")).unwrap(),
        before_lock
    );
}

#[test]
fn qualification_flags_drv_changes_until_build_check_passes() {
    let consumer = copy_fixture_to_temp("diamond_divergence");
    let (lock_path, flake_path) = resolve_target_paths(consumer.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();
    let clean_lock =
        fs::read_to_string(fixture_dir("clean_single_rev").join("flake.lock")).unwrap();
    let runner_eval = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: Some(clean_lock.clone()),
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/old-app.drv", true),
        after_outputs: single_output("/nix/store/new-app.drv", true),
        check_ok: true,
    };
    let qual_eval = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner_eval,
    )
    .unwrap();
    assert_eq!(qual_eval.status, "passed_eval_with_drv_changes");
    assert!(!qual_eval.safe_to_recommend);
    assert_eq!(qual_eval.outputs.changed.len(), 1);

    let runner_check = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: Some(clean_lock),
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/old-app.drv", true),
        after_outputs: single_output("/nix/store/new-app.drv", true),
        check_ok: true,
    };
    let qual_check = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Check,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner_check,
    )
    .unwrap();
    assert_eq!(qual_check.status, "passed_check_with_drv_changes");
    assert!(qual_check.safe_to_recommend);
}

#[test]
fn qualification_rejects_eval_regression_and_flake_check_failure() {
    let consumer = copy_fixture_to_temp("diamond_divergence");
    let (lock_path, flake_path) = resolve_target_paths(consumer.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();

    let runner = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: None,
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/old-app.drv", true),
        after_outputs: single_output("/nix/store/old-app.drv", false),
        check_ok: false,
    };
    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner,
    )
    .unwrap();

    assert_eq!(qual.status, "check_failed");
    assert!(!qual.safe_to_recommend);
    assert_eq!(qual.outputs.regressed.len(), 1);
    assert!(!qual.flake_check.ok);
}

#[test]
fn diamond_shared_node_traverses_both_incoming_paths() {
    let temp = TempDir::new().unwrap();
    let lock = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs": "harbor-rs-canon",
                    "a": "dep-a",
                    "b": "dep-b"
                }
            },
            "harbor-rs-canon": {
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "lastModified": 2000
                }
            },
            "dep-a": {
                "inputs": { "shared": "shared-node" },
                "locked": { "type": "github", "owner": "caniko", "repo": "dep-a", "rev": "1111111111111111111111111111111111111111" }
            },
            "dep-b": {
                "inputs": { "shared": "shared-node" },
                "locked": { "type": "github", "owner": "caniko", "repo": "dep-b", "rev": "2222222222222222222222222222222222222222" }
            },
            "shared-node": {
                "inputs": { "harbor-rs": "harbor-rs-old" },
                "locked": { "type": "github", "owner": "caniko", "repo": "shared", "rev": "3333333333333333333333333333333333333333" }
            },
            "harbor-rs-old": {
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "lastModified": 1000
                }
            }
        },
        "root": "root",
        "version": 7
    });
    let lock_path = temp.path().join("flake.lock");
    fs::write(&lock_path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path: None,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();

    let paths: Vec<&str> = report
        .suggestions
        .iter()
        .map(|s| s.path_display.as_str())
        .collect();
    assert_eq!(paths, vec!["a/shared/harbor-rs", "b/shared/harbor-rs"]);
}

#[test]
fn combined_proposed_follows_prevents_mutual_cycle() {
    let temp = TempDir::new().unwrap();
    // Newer harbor-rs lives under b/harbor-rs, while newer harbor-meta lives under
    // a/harbor-rs/harbor-meta. Aligning a/harbor-rs -> b/harbor-rs AND
    // b/harbor-rs/harbor-meta -> a/harbor-rs/harbor-meta would form a mutual cycle.
    let lock = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "a": "dep-a",
                    "b": "dep-b"
                }
            },
            "dep-a": {
                "inputs": { "harbor-rs": "harbor-rs-old" },
                "locked": { "type": "github", "owner": "caniko", "repo": "dep-a", "rev": "1111111111111111111111111111111111111111" }
            },
            "dep-b": {
                "inputs": { "harbor-rs": "harbor-rs-new" },
                "locked": { "type": "github", "owner": "caniko", "repo": "dep-b", "rev": "2222222222222222222222222222222222222222" }
            },
            "harbor-rs-old": {
                "inputs": { "harbor-meta": "harbor-meta-new" },
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "lastModified": 1000
                }
            },
            "harbor-rs-new": {
                "inputs": { "harbor-meta": "harbor-meta-old" },
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "lastModified": 2000
                }
            },
            "harbor-meta-new": {
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-meta",
                    "rev": "cccccccccccccccccccccccccccccccccccccccc",
                    "lastModified": 2000
                }
            },
            "harbor-meta-old": {
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-meta",
                    "rev": "dddddddddddddddddddddddddddddddddddddddd",
                    "lastModified": 1000
                }
            }
        },
        "root": "root",
        "version": 7
    });
    let lock_path = temp.path().join("flake.lock");
    fs::write(&lock_path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path: None,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();

    let has_a_rs = report
        .suggestions
        .iter()
        .any(|s| s.path_display == "a/harbor-rs" && s.follow_target == "b/harbor-rs");
    let has_b_meta = report.suggestions.iter().any(|s| {
        s.path_display == "b/harbor-rs/harbor-meta" && s.follow_target == "a/harbor-rs/harbor-meta"
    });
    assert!(
        has_a_rs,
        "expected outer suggestion a/harbor-rs -> b/harbor-rs"
    );
    assert!(
        !has_b_meta,
        "must not emit mutually cyclic suggestion b/harbor-rs/harbor-meta -> a/harbor-rs/harbor-meta"
    );
}

#[test]
fn qualification_flags_incompatible_suggestions_as_unsafe() {
    let consumer = copy_fixture_to_temp("diamond_divergence");
    // Rewrite flake.nix so none of the divergent root inputs are declared, making all
    // suggestions incompatible with flake.nix.
    fs::write(
        consumer.path().join("flake.nix"),
        "{\n  inputs.harbor-rs.url = \"github:caniko/harbor-rs\";\n  outputs = _: {};\n}\n",
    )
    .unwrap();
    let (lock_path, flake_path) = resolve_target_paths(consumer.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();
    assert!(report.summary.accidental_divergences > 0);

    let runner = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: None,
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/app.drv", true),
        after_outputs: single_output("/nix/store/app.drv", true),
        check_ok: true,
    };
    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner,
    )
    .unwrap();
    assert_eq!(qual.status, "unqualified_incompatible_suggestions");
    assert!(!qual.safe_to_recommend);
    assert!(!qual.flake_check.ok);
}

fn alias_root_drift_locks() -> (serde_json::Value, serde_json::Value) {
    let before = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs": "harbor-rs-canon",
                    "service": "service-node",
                    "nixpkgs": ["service", "harbor-rs", "nixpkgs"]
                }
            },
            "harbor-rs-canon": {
                "inputs": { "nixpkgs": "nixpkgs-new" },
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "lastModified": 2000 }
            },
            "service-node": {
                "inputs": { "harbor-rs": "harbor-rs-old" },
                "locked": { "type": "github", "owner": "caniko", "repo": "service", "rev": "1111111111111111111111111111111111111111" }
            },
            "harbor-rs-old": {
                "inputs": { "nixpkgs": "nixpkgs-old" },
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "lastModified": 1000 }
            },
            "nixpkgs-old": { "locked": { "type": "github", "owner": "NixOS", "repo": "nixpkgs", "rev": "1111000011110000111100001111000011110000" } },
            "nixpkgs-new": { "locked": { "type": "github", "owner": "NixOS", "repo": "nixpkgs", "rev": "2222000022220000222200002222000022220000" } }
        },
        "root": "root",
        "version": 7
    });
    let after = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs": "harbor-rs-canon",
                    "service": "service-node",
                    "nixpkgs": ["service", "harbor-rs", "nixpkgs"]
                }
            },
            "harbor-rs-canon": {
                "inputs": { "nixpkgs": "nixpkgs-new" },
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "lastModified": 2000 }
            },
            "service-node": {
                "inputs": { "harbor-rs": ["harbor-rs"] },
                "locked": { "type": "github", "owner": "caniko", "repo": "service", "rev": "1111111111111111111111111111111111111111" }
            },
            "nixpkgs-new": { "locked": { "type": "github", "owner": "NixOS", "repo": "nixpkgs", "rev": "2222000022220000222200002222000022220000" } }
        },
        "root": "root",
        "version": 7
    });
    (before, after)
}

#[test]
fn qualification_detects_unexpected_root_drift_through_follows_alias() {
    let temp = TempDir::new().unwrap();
    let flake_nix = r#"{
  inputs = {
    harbor-rs.url = "github:caniko/harbor-rs";
    service.url = "github:caniko/service";
    nixpkgs.follows = "service/harbor-rs/nixpkgs";
  };
  outputs = _: {};
}
"#;
    let (before_lock, after_lock) = alias_root_drift_locks();
    fs::write(temp.path().join("flake.nix"), flake_nix).unwrap();
    fs::write(
        temp.path().join("flake.lock"),
        serde_json::to_string_pretty(&before_lock).unwrap(),
    )
    .unwrap();

    let (lock_path, flake_path) = resolve_target_paths(temp.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();

    let runner = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: Some(serde_json::to_string_pretty(&after_lock).unwrap()),
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/old-app.drv", true),
        after_outputs: single_output("/nix/store/new-app.drv", true),
        check_ok: true,
    };
    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: temp.path().to_path_buf(),
            mode: QualifyMode::Check,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner,
    )
    .unwrap();
    assert_eq!(qual.status, "unexpected_root_drift");
    assert!(!qual.safe_to_recommend);
    assert_eq!(qual.unexpected_root_changes.len(), 1);
    assert_eq!(qual.unexpected_root_changes[0].input, "nixpkgs");
}

#[cfg(unix)]
struct SymlinkGuardRunner {
    aligned_lock: String,
}

#[cfg(unix)]
impl NixRunner for SymlinkGuardRunner {
    fn flake_lock(&self, work_dir: &Path) -> Result<CommandOutcome> {
        assert!(
            !fs::symlink_metadata(work_dir.join("flake.nix"))?
                .file_type()
                .is_symlink(),
            "work_dir/flake.nix must be a detached regular file"
        );
        assert!(
            !fs::symlink_metadata(work_dir.join("flake.lock"))?
                .file_type()
                .is_symlink(),
            "work_dir/flake.lock must be a detached regular file"
        );
        fs::write(work_dir.join("flake.lock"), &self.aligned_lock)?;
        Ok(CommandOutcome {
            ok: true,
            stderr: String::new(),
        })
    }

    fn eval_outputs(
        &self,
        _work_dir: &Path,
        _system: &str,
        _attrs: &[String],
    ) -> Result<std::result::Result<BTreeMap<String, EvaluatedOutput>, String>> {
        Ok(Ok(single_output("/nix/store/aaa-app.drv", true)))
    }

    fn flake_check(
        &self,
        _work_dir: &Path,
        _system: &str,
        _no_build: bool,
    ) -> Result<CommandOutcome> {
        Ok(CommandOutcome {
            ok: true,
            stderr: String::new(),
        })
    }
}

struct CapturePatchedFlakeRunner {
    aligned_lock: String,
    captured_flake: std::sync::Mutex<String>,
}

impl NixRunner for CapturePatchedFlakeRunner {
    fn flake_lock(&self, work_dir: &Path) -> Result<CommandOutcome> {
        *self.captured_flake.lock().unwrap() = fs::read_to_string(work_dir.join("flake.nix"))?;
        fs::write(work_dir.join("flake.lock"), &self.aligned_lock)?;
        Ok(CommandOutcome {
            ok: true,
            stderr: String::new(),
        })
    }

    fn eval_outputs(
        &self,
        _work_dir: &Path,
        _system: &str,
        _attrs: &[String],
    ) -> Result<std::result::Result<BTreeMap<String, EvaluatedOutput>, String>> {
        Ok(Ok(single_output("/nix/store/aaa-app.drv", true)))
    }

    fn flake_check(
        &self,
        _work_dir: &Path,
        _system: &str,
        _no_build: bool,
    ) -> Result<CommandOutcome> {
        Ok(CommandOutcome {
            ok: true,
            stderr: String::new(),
        })
    }
}

#[cfg(unix)]
#[test]
fn qualification_detaches_symlinked_flake_and_lock_before_writing() {
    use std::os::unix::fs::symlink;

    let external = TempDir::new().unwrap();
    let consumer = TempDir::new().unwrap();
    let src = fixture_dir("diamond_divergence");
    let real_flake = external.path().join("real-flake.nix");
    let real_lock = external.path().join("real-flake.lock");
    fs::copy(src.join("flake.nix"), &real_flake).unwrap();
    fs::copy(src.join("flake.lock"), &real_lock).unwrap();
    let before_flake = fs::read(&real_flake).unwrap();
    let before_lock = fs::read(&real_lock).unwrap();

    // Absolute symlinks pointing outside the consumer workspace.
    symlink(&real_flake, consumer.path().join("flake.nix")).unwrap();
    symlink(&real_lock, consumer.path().join("flake.lock")).unwrap();

    let (lock_path, flake_path) = resolve_target_paths(consumer.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();

    let clean_lock =
        fs::read_to_string(fixture_dir("clean_single_rev").join("flake.lock")).unwrap();
    let runner = SymlinkGuardRunner {
        aligned_lock: clean_lock,
    };
    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner,
    )
    .unwrap();

    assert_eq!(qual.status, "passed_no_drv_change");
    assert!(qual.safe_to_recommend);
    // External symlink targets MUST remain untouched.
    assert_eq!(fs::read(&real_flake).unwrap(), before_flake);
    assert_eq!(fs::read(&real_lock).unwrap(), before_lock);
}

#[allow(clippy::too_many_lines)]
#[test]
fn qualification_rejects_partial_edits_leaving_accidental_drift() {
    let temp = TempDir::new().unwrap();
    // `service-a` is explicitly declared (compatible), while `service-b` is
    // absent from the parsed inputs (e.g. declared via `inherit` or external
    // helper), producing one applicable and one incompatible suggestion.
    let flake_nix = r#"{
  inputs = {
    harbor-rs.url = "github:caniko/harbor-rs";
    service-a.url = "github:caniko/service-a";
  };
  outputs = _: {};
}
"#;
    let before_lock = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs": "harbor-rs-canon",
                    "service-a": "service-a-node",
                    "service-b": "service-b-node"
                }
            },
            "harbor-rs-canon": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "lastModified": 3000 }
            },
            "service-a-node": {
                "inputs": { "harbor-rs": "harbor-rs-old-a" },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-a", "rev": "1111111111111111111111111111111111111111" }
            },
            "service-b-node": {
                "inputs": { "harbor-rs": "harbor-rs-old-b" },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-b", "rev": "2222222222222222222222222222222222222222" }
            },
            "harbor-rs-old-a": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "lastModified": 2000 }
            },
            "harbor-rs-old-b": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "cccccccccccccccccccccccccccccccccccccccc", "lastModified": 1000 }
            }
        },
        "root": "root",
        "version": 7
    });
    // After applying only `service-a`, `service-b/harbor-rs` still drifts.
    let partial_after_lock = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs": "harbor-rs-canon",
                    "service-a": "service-a-node",
                    "service-b": "service-b-node"
                }
            },
            "harbor-rs-canon": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "lastModified": 3000 }
            },
            "service-a-node": {
                "inputs": { "harbor-rs": ["harbor-rs"] },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-a", "rev": "1111111111111111111111111111111111111111" }
            },
            "service-b-node": {
                "inputs": { "harbor-rs": "harbor-rs-old-b" },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-b", "rev": "2222222222222222222222222222222222222222" }
            },
            "harbor-rs-old-b": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "cccccccccccccccccccccccccccccccccccccccc", "lastModified": 1000 }
            }
        },
        "root": "root",
        "version": 7
    });

    fs::write(temp.path().join("flake.nix"), flake_nix).unwrap();
    fs::write(
        temp.path().join("flake.lock"),
        serde_json::to_string_pretty(&before_lock).unwrap(),
    )
    .unwrap();

    let (lock_path, flake_path) = resolve_target_paths(temp.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();
    assert_eq!(report.suggestions.len(), 2);
    assert_eq!(
        report
            .suggestions
            .iter()
            .filter(|s| s.compatible_with_flake_nix)
            .count(),
        1
    );

    let runner = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: Some(serde_json::to_string_pretty(&partial_after_lock).unwrap()),
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/aaa-app.drv", true),
        after_outputs: single_output("/nix/store/aaa-app.drv", true),
        check_ok: true,
    };
    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: temp.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner,
    )
    .unwrap();

    assert_eq!(qual.status, "unresolved_accidental_drift");
    assert!(!qual.safe_to_recommend);
    assert_eq!(qual.applied_suggestions.len(), 1);
    assert_eq!(qual.after_component_revisions.get("harbor-rs"), Some(&2));
}

#[allow(clippy::too_many_lines)]
#[test]
fn qualification_honors_explicitly_selected_flake_path() {
    use std::sync::Mutex;

    // Subcase A: sibling `flake.nix` exists with unrelated content, while
    // `--flake` points to an alternate flake file in the same directory.
    let consumer = TempDir::new().unwrap();
    let external = TempDir::new().unwrap();
    let src = fixture_dir("diamond_divergence");
    fs::copy(src.join("flake.lock"), consumer.path().join("flake.lock")).unwrap();
    let stale_sibling = "{\n  inputs = {};\n  outputs = _: {};\n}\n";
    fs::write(consumer.path().join("flake.nix"), stale_sibling).unwrap();

    let explicit_flake = consumer.path().join("alt-flake.nix");
    fs::copy(src.join("flake.nix"), &explicit_flake).unwrap();
    let explicit_before = fs::read_to_string(&explicit_flake).unwrap();

    let (lock_path, flake_path) =
        resolve_target_paths(consumer.path(), Some(&explicit_flake), false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();

    let clean_lock =
        fs::read_to_string(fixture_dir("clean_single_rev").join("flake.lock")).unwrap();
    let runner = CapturePatchedFlakeRunner {
        aligned_lock: clean_lock.clone(),
        captured_flake: Mutex::new(String::new()),
    };
    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner,
    )
    .unwrap();
    assert_eq!(qual.status, "passed_no_drv_change");
    assert!(qual.safe_to_recommend);
    let captured = runner.captured_flake.lock().unwrap().clone();
    assert!(
        captured.contains("service-a.inputs.harbor-rs.follows = \"harbor-rs\";"),
        "expected explicitly selected flake to be patched, got:\n{captured}"
    );
    assert_eq!(
        fs::read_to_string(consumer.path().join("flake.nix")).unwrap(),
        stale_sibling
    );
    assert_eq!(
        fs::read_to_string(&explicit_flake).unwrap(),
        explicit_before
    );

    // Subcase B: no sibling `flake.nix` exists at all, only `--flake`.
    fs::remove_file(consumer.path().join("flake.nix")).unwrap();
    let runner_no_sibling = CapturePatchedFlakeRunner {
        aligned_lock: clean_lock.clone(),
        captured_flake: Mutex::new(String::new()),
    };
    let qual_no_sibling = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner_no_sibling,
    )
    .unwrap();
    assert_eq!(qual_no_sibling.status, "passed_no_drv_change");
    assert!(qual_no_sibling.safe_to_recommend);
    assert!(!consumer.path().join("flake.nix").exists());

    // Subcase C: cross-directory `--flake` is rejected explicitly rather than
    // evaluating with mismatched relative-path context.
    let external_flake = external.path().join("other-flake.nix");
    fs::copy(src.join("flake.nix"), &external_flake).unwrap();
    let (ext_lock, ext_flake) =
        resolve_target_paths(consumer.path(), Some(&external_flake), false).unwrap();
    let ext_report = analyze_lock_file(&AnalyzeOptions {
        lock_path: ext_lock,
        flake_path: ext_flake,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();
    let runner_external = CapturePatchedFlakeRunner {
        aligned_lock: clean_lock,
        captured_flake: Mutex::new(String::new()),
    };
    let err = qualify_report_with_runner(
        &ext_report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner_external,
    )
    .expect_err("cross-directory --flake must be rejected during qualification");
    assert!(
        err.to_string().contains("same directory"),
        "unexpected error: {err:#}"
    );
}

#[allow(clippy::too_many_lines)]
#[test]
fn source_only_harbor_input_excluded_from_flake_canonical_and_follows() {
    let temp = TempDir::new().unwrap();
    let flake_nix = r#"{
  inputs = {
    harbor-rs-src = {
      url = "github:caniko/harbor-rs";
      flake = false;
    };
    service-a.url = "github:caniko/service-a";
    service-b.url = "github:caniko/service-b";
  };
  outputs = _: {};
}
"#;
    let lock = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs-src": "harbor-rs-src-node",
                    "service-a": "service-a-node",
                    "service-b": "service-b-node"
                }
            },
            "harbor-rs-src-node": {
                "flake": false,
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "lastModified": 3000
                }
            },
            "service-a-node": {
                "inputs": { "harbor-rs": "harbor-rs-flake-old" },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-a", "rev": "1111111111111111111111111111111111111111" }
            },
            "service-b-node": {
                "inputs": { "harbor-rs": "harbor-rs-flake-new" },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-b", "rev": "2222222222222222222222222222222222222222" }
            },
            "harbor-rs-flake-old": {
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "lastModified": 1000
                }
            },
            "harbor-rs-flake-new": {
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "cccccccccccccccccccccccccccccccccccccccc",
                    "lastModified": 2000
                }
            }
        },
        "root": "root",
        "version": 7
    });
    let lock_path = temp.path().join("flake.lock");
    let flake_path = temp.path().join("flake.nix");
    fs::write(&flake_path, flake_nix).unwrap();
    fs::write(&lock_path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();

    // Test both with flake.nix and lockfile-only (`flake_path: None`).
    for maybe_flake in [Some(flake_path.clone()), None] {
        let report = analyze_lock_file(&AnalyzeOptions {
            lock_path: lock_path.clone(),
            flake_path: maybe_flake,
            components: Vec::new(),
            only_divergent: false,
            include_intentional: false,
        })
        .unwrap();

        let rs = report
            .components
            .iter()
            .find(|c| c.component == "harbor-rs")
            .unwrap();
        assert_eq!(
            rs.canonical.path, "service-b/harbor-rs",
            "canonical must prefer flake input over source-only root input"
        );
        let src_occ = rs
            .occurrences
            .iter()
            .find(|o| o.path_display == "harbor-rs-src")
            .unwrap();
        assert_eq!(src_occ.classification, Classification::IntentionalIsolation);
        assert!(
            src_occ
                .reasons
                .iter()
                .any(|r| r.code == "source_only_input_boundary")
        );
        assert_eq!(report.suggestions.len(), 1);
        assert_eq!(report.suggestions[0].path_display, "service-a/harbor-rs");
        assert_eq!(report.suggestions[0].follow_target, "service-b/harbor-rs");
        assert!(
            report
                .suggestions
                .iter()
                .all(|s| s.follow_target != "harbor-rs-src")
        );
    }
}

#[allow(clippy::too_many_lines)]
#[test]
fn qualification_respects_requested_component_scope_for_remaining_drift() {
    let temp = TempDir::new().unwrap();
    let flake_nix = r#"{
  inputs = {
    harbor-rs.url = "github:caniko/harbor-rs";
    service-a.url = "github:caniko/service-a";
    service-b.url = "github:caniko/service-b";
  };
  outputs = _: {};
}
"#;
    let before_lock = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs": "harbor-rs-canon",
                    "service-a": "service-a-node",
                    "service-b": "service-b-node"
                }
            },
            "harbor-rs-canon": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "lastModified": 3000 }
            },
            "service-a-node": {
                "inputs": {
                    "harbor-rs": "harbor-rs-old",
                    "harbor-py": "harbor-py-new"
                },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-a", "rev": "1111111111111111111111111111111111111111" }
            },
            "service-b-node": {
                "inputs": { "harbor-py": "harbor-py-old" },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-b", "rev": "2222222222222222222222222222222222222222" }
            },
            "harbor-rs-old": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "lastModified": 1000 }
            },
            "harbor-py-new": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-py", "rev": "cccccccccccccccccccccccccccccccccccccccc", "lastModified": 2000 }
            },
            "harbor-py-old": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-py", "rev": "dddddddddddddddddddddddddddddddddddddddd", "lastModified": 1000 }
            }
        },
        "root": "root",
        "version": 7
    });
    // Relock resolves `harbor-rs` completely while leaving out-of-scope `harbor-py` divergent.
    let after_lock = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs": "harbor-rs-canon",
                    "service-a": "service-a-node",
                    "service-b": "service-b-node"
                }
            },
            "harbor-rs-canon": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-rs", "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "lastModified": 3000 }
            },
            "service-a-node": {
                "inputs": {
                    "harbor-rs": ["harbor-rs"],
                    "harbor-py": "harbor-py-new"
                },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-a", "rev": "1111111111111111111111111111111111111111" }
            },
            "service-b-node": {
                "inputs": { "harbor-py": "harbor-py-old" },
                "locked": { "type": "github", "owner": "caniko", "repo": "service-b", "rev": "2222222222222222222222222222222222222222" }
            },
            "harbor-py-new": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-py", "rev": "cccccccccccccccccccccccccccccccccccccccc", "lastModified": 2000 }
            },
            "harbor-py-old": {
                "locked": { "type": "github", "owner": "caniko", "repo": "harbor-py", "rev": "dddddddddddddddddddddddddddddddddddddddd", "lastModified": 1000 }
            }
        },
        "root": "root",
        "version": 7
    });
    fs::write(temp.path().join("flake.nix"), flake_nix).unwrap();
    fs::write(
        temp.path().join("flake.lock"),
        serde_json::to_string_pretty(&before_lock).unwrap(),
    )
    .unwrap();

    let (lock_path, flake_path) = resolve_target_paths(temp.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: vec!["harbor-rs".to_owned()],
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();
    let runner = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: Some(serde_json::to_string_pretty(&after_lock).unwrap()),
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/aaa-app.drv", true),
        after_outputs: single_output("/nix/store/aaa-app.drv", true),
        check_ok: true,
    };
    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: temp.path().to_path_buf(),
            mode: QualifyMode::Eval,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: vec!["harbor-rs".to_owned()],
        },
        &runner,
    )
    .unwrap();
    assert_eq!(qual.status, "passed_no_drv_change");
    assert!(qual.safe_to_recommend);
    assert_eq!(qual.after_component_revisions.get("harbor-rs"), Some(&1));
    assert!(!qual.after_component_revisions.contains_key("harbor-py"));
}

#[test]
fn qualification_rejects_removed_baseline_outputs_even_in_check_mode() {
    let consumer = copy_fixture_to_temp("diamond_divergence");
    let (lock_path, flake_path) = resolve_target_paths(consumer.path(), None, false).unwrap();
    let report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();
    let clean_lock =
        fs::read_to_string(fixture_dir("clean_single_rev").join("flake.lock")).unwrap();
    let runner = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: Some(clean_lock),
        eval_calls: AtomicUsize::new(0),
        before_outputs: single_output("/nix/store/old-app.drv", true),
        after_outputs: BTreeMap::new(),
        check_ok: true,
    };
    let qual = qualify_report_with_runner(
        &report,
        &QualifyOptions {
            consumer_dir: consumer.path().to_path_buf(),
            mode: QualifyMode::Check,
            system: "x86_64-linux".to_owned(),
            attrs: Vec::new(),
            components: Vec::new(),
        },
        &runner,
    )
    .unwrap();
    assert_eq!(qual.status, "check_failed");
    assert!(!qual.safe_to_recommend);
    assert_eq!(qual.outputs.removed.len(), 1);
    assert_eq!(qual.outputs.removed[0].attr, "packages.default");
}

#[test]
fn explicit_transitive_original_rev_pin_is_classified_as_intentional_isolation() {
    let temp = TempDir::new().unwrap();
    let lock = serde_json::json!({
        "nodes": {
            "root": {
                "inputs": {
                    "harbor-rs": "harbor-rs-canon",
                    "pinned-dep": "pinned-dep-node"
                }
            },
            "harbor-rs-canon": {
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "lastModified": 2000
                },
                "original": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs"
                }
            },
            "pinned-dep-node": {
                "inputs": { "harbor-rs": "harbor-rs-pinned" },
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "pinned-dep",
                    "rev": "1111111111111111111111111111111111111111"
                }
            },
            "harbor-rs-pinned": {
                "locked": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "lastModified": 1000
                },
                "original": {
                    "type": "github",
                    "owner": "caniko",
                    "repo": "harbor-rs",
                    "rev": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                }
            }
        },
        "root": "root",
        "version": 7
    });
    let lock_path = temp.path().join("flake.lock");
    fs::write(&lock_path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();

    let default_report = analyze_lock_file(&AnalyzeOptions {
        lock_path: lock_path.clone(),
        flake_path: None,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: false,
    })
    .unwrap();
    assert_eq!(default_report.summary.accidental_divergences, 0);
    assert_eq!(default_report.summary.intentional_isolations, 1);
    assert!(default_report.suggestions.is_empty());
    assert_eq!(default_report.skipped_intentional.len(), 1);
    assert!(
        default_report.skipped_intentional[0]
            .reasons
            .iter()
            .any(|r| r.code == "explicit_rev_pin")
    );

    let opt_in_report = analyze_lock_file(&AnalyzeOptions {
        lock_path,
        flake_path: None,
        components: Vec::new(),
        only_divergent: false,
        include_intentional: true,
    })
    .unwrap();
    assert_eq!(opt_in_report.suggestions.len(), 1);
    assert_eq!(
        opt_in_report.suggestions[0].path_display,
        "pinned-dep/harbor-rs"
    );
}
