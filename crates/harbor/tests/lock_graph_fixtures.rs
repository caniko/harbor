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

    let runner_eval = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: None,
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
        },
        &runner_eval,
    )
    .unwrap();
    assert_eq!(qual_eval.status, "passed_eval_with_drv_changes");
    assert!(!qual_eval.safe_to_recommend);
    assert_eq!(qual_eval.outputs.changed.len(), 1);

    let runner_check = MockNixRunner {
        lock_ok: true,
        aligned_lock_json: None,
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
        },
        &runner,
    )
    .unwrap();
    assert_eq!(qual.status, "unexpected_root_drift");
    assert!(!qual.safe_to_recommend);
    assert_eq!(qual.unexpected_root_changes.len(), 1);
    assert_eq!(qual.unexpected_root_changes[0].input, "nixpkgs");
}
