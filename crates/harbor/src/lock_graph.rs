//! Consumer `flake.lock` (+ optional `flake.nix`) Harbor dependency-graph
//! diagnostic.
//!
//! Enumerates every dependency path introducing a Harbor component revision,
//! distinguishes likely intentional isolation from accidental transitive drift,
//! and emits minimal `inputs.<x>.inputs.<y>.follows = ...` suggestions
//! compatible with the consumer's `flake.nix`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::align::read_json;
use crate::flake_nix::{
    FlakeNixInfo, FlakeNixPlacement, escape_nix_string, format_full_follows_expr, format_nix_attr,
    to_nix_input_attr_path,
};
use crate::qualify::QualificationReport;

pub const SCHEMA_VERSION: u32 = 1;

const DEFAULT_BRANCH_REFS: &[&str] = &[
    "trunk",
    "main",
    "master",
    "refs/heads/trunk",
    "refs/heads/main",
    "refs/heads/master",
];

/// Case-insensitive phrases in adjacent `flake.nix` comments that signal
/// deliberate isolation rather than a generic description of what an input does.
const ISOLATION_COMMENT_MARKERS: &[&str] = &[
    "own lock",
    "keeps its own",
    "keep its own",
    "keep its exact revision",
    "keep exact revision",
    "keep the derivation",
    "prebuild cached",
    "do not follow",
    "don't follow",
    "no follows",
    "intentionally",
    "intentional isolation",
    "isolated",
    "legacy overlay",
    "compatibility facade",
    "transitional compatibility",
    "historical documentation",
    "historical dependency",
    "version gate",
    "ci shell only",
    "pinned legacy",
    "separate lock",
    "deliberately pinned",
    "pinned as-is",
    "keep pinned",
];

#[derive(Debug, Clone)]
pub struct AnalyzeOptions {
    pub lock_path: PathBuf,
    pub flake_path: Option<PathBuf>,
    pub components: Vec<String>,
    pub only_divergent: bool,
    pub include_intentional: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Canonical,
    AccidentalDivergence,
    IntentionalIsolation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClassificationReason {
    pub code: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LockGraphReport {
    pub schema_version: u32,
    pub lock_path: String,
    pub flake_path: Option<String>,
    pub summary: LockGraphSummary,
    pub components: Vec<ComponentGraphReport>,
    pub suggestions: Vec<FollowsSuggestion>,
    pub skipped_intentional: Vec<SkippedIntentional>,
    pub qualification: Option<QualificationReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LockGraphSummary {
    pub total_harbor_components: usize,
    pub divergent_components: usize,
    pub total_occurrences: usize,
    pub divergent_occurrences: usize,
    pub accidental_divergences: usize,
    pub intentional_isolations: usize,
    pub minimal_suggestions: usize,
    pub subsumed_divergences: usize,
    pub harbor_rs_revisions: usize,
    pub harbor_meta_revisions: usize,
    pub clean: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentGraphReport {
    pub component: String,
    pub family: String,
    pub is_legacy_repo: bool,
    pub distinct_revisions: usize,
    pub divergent: bool,
    pub canonical: CanonicalTarget,
    pub revisions: Vec<RevisionGroup>,
    pub occurrences: Vec<HarborOccurrence>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CanonicalTarget {
    pub rev: String,
    pub path: String,
    pub node_key: String,
    pub follow_target: Option<String>,
    pub selection_reason: String,
    pub last_modified: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RevisionGroup {
    pub rev: String,
    pub is_canonical: bool,
    pub last_modified: Option<i64>,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HarborOccurrence {
    pub path: Vec<String>,
    pub path_display: String,
    pub node_key: String,
    pub rev: String,
    pub last_modified: Option<i64>,
    pub source_type: String,
    pub source_url: Option<String>,
    pub original_ref: Option<String>,
    pub original_rev_pinned: bool,
    pub submodules: bool,
    pub is_canonical: bool,
    pub classification: Classification,
    pub reasons: Vec<ClassificationReason>,
    pub aliased_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FollowsSuggestion {
    pub component: String,
    pub path: Vec<String>,
    pub path_display: String,
    pub from_rev: String,
    pub to_rev: String,
    pub follow_target: String,
    pub nix_expr: String,
    pub flake_nix_placement: FlakeNixPlacement,
    pub classification: Classification,
    pub compatible_with_flake_nix: bool,
    pub subsumes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedIntentional {
    pub component: String,
    pub path: Vec<String>,
    pub path_display: String,
    pub rev: String,
    pub reasons: Vec<ClassificationReason>,
}

/// Resolve a consumer directory or direct `flake.lock` path into
/// `(lock_path, optional_flake_path)`.
pub fn resolve_target_paths(
    path: &Path,
    explicit_flake: Option<&Path>,
    no_flake: bool,
) -> Result<(PathBuf, Option<PathBuf>)> {
    let lock_path = if path.is_dir() {
        path.join("flake.lock")
    } else {
        path.to_path_buf()
    };
    if !lock_path.is_file() {
        bail!("lockfile does not exist: {}", lock_path.display());
    }

    let flake_path = if no_flake {
        None
    } else if let Some(explicit) = explicit_flake {
        if !explicit.is_file() {
            bail!("flake.nix does not exist: {}", explicit.display());
        }
        Some(explicit.to_path_buf())
    } else {
        let sibling = lock_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("flake.nix");
        sibling.is_file().then_some(sibling)
    };

    Ok((lock_path, flake_path))
}

/// Analyze a consumer `flake.lock` (and optional `flake.nix`) from disk.
pub fn analyze_lock_file(options: &AnalyzeOptions) -> Result<LockGraphReport> {
    let lock = read_json(&options.lock_path)?;
    let flake_info = match &options.flake_path {
        Some(path) => {
            let text =
                fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
            Some(FlakeNixInfo::parse(&text))
        }
        None => None,
    };
    analyze_lock_value(&lock, flake_info.as_ref(), options)
}

/// Analyze a parsed `flake.lock` JSON value and optional parsed `flake.nix`.
#[allow(clippy::too_many_lines)]
pub fn analyze_lock_value(
    lock: &Value,
    flake: Option<&FlakeNixInfo>,
    options: &AnalyzeOptions,
) -> Result<LockGraphReport> {
    let root_key = lock.get("root").and_then(Value::as_str).unwrap_or("root");
    let nodes = lock
        .get("nodes")
        .and_then(Value::as_object)
        .with_context(|| format!("{} has no `nodes` object", options.lock_path.display()))?;
    if !nodes.contains_key(root_key) {
        bail!(
            "{} has no root node `{root_key}`",
            options.lock_path.display()
        );
    }

    let mut graph = traverse_lock(nodes, root_key);
    if let Some(info) = flake {
        for occ in &mut graph.harbor_occurrences {
            if info
                .spec_for(&occ.path)
                .is_some_and(|spec| spec.is_non_flake)
            {
                occ.is_non_flake = true;
            }
        }
    }

    // Group raw Harbor occurrences by component repo name.
    let mut grouped: BTreeMap<String, Vec<RawOccurrence>> = BTreeMap::new();
    for occ in graph.harbor_occurrences {
        grouped
            .entry(occ.identity.repo.clone())
            .or_default()
            .push(occ);
    }

    // Track direct root Harbor flake inputs (for choosing canonical children
    // like `harbor-rs/harbor-meta`), excluding source-only (`flake = false`)
    // inputs.
    let root_harbor_inputs: BTreeSet<String> = grouped
        .values()
        .flatten()
        .filter(|occ| occ.path.len() == 1 && !occ.is_non_flake)
        .map(|occ| occ.path[0].clone())
        .chain(
            graph
                .root_aliases
                .iter()
                .filter(|(alias, target_key)| {
                    let node_non_flake = nodes
                        .get(target_key.as_str())
                        .and_then(|n| n.get("flake"))
                        .and_then(Value::as_bool)
                        == Some(false);
                    let flake_non_flake = flake.is_some_and(|info| {
                        info.spec_for(std::slice::from_ref(*alias))
                            .is_some_and(|spec| spec.is_non_flake)
                    });
                    !node_non_flake && !flake_non_flake
                })
                .map(|(alias, _)| alias.clone()),
        )
        .collect();

    let mut all_components = Vec::new();
    let mut candidate_divergences: Vec<CandidateDivergence> = Vec::new();
    let mut skipped_intentional = Vec::new();

    for (component_name, raw_occs) in grouped {
        let canonical = select_canonical(
            &component_name,
            &raw_occs,
            &graph.root_aliases,
            &root_harbor_inputs,
            flake,
        );
        let canonical_is_non_flake = raw_occs
            .iter()
            .find(|o| o.node_key == canonical.node_key && o.path_display == canonical.path)
            .is_some_and(|o| o.is_non_flake);
        let canonical_node_inputs = nodes
            .get(&canonical.node_key)
            .and_then(Value::as_object)
            .map(node_input_keys)
            .unwrap_or_default();
        let canonical_ref = nodes
            .get(&canonical.node_key)
            .and_then(Value::as_object)
            .and_then(original_ref);

        let distinct_revs: BTreeSet<&str> = raw_occs.iter().map(|o| o.rev.as_str()).collect();
        let distinct_revisions = distinct_revs.len();
        let divergent = distinct_revisions > 1;

        let mut revision_map: BTreeMap<String, (Option<i64>, Vec<String>)> = BTreeMap::new();
        let mut occurrences = Vec::with_capacity(raw_occs.len());

        for raw in &raw_occs {
            let entry = revision_map
                .entry(raw.rev.clone())
                .or_insert_with(|| (raw.last_modified, Vec::new()));
            if entry.0.is_none() {
                entry.0 = raw.last_modified;
            }
            entry.1.push(raw.path_display.clone());

            let is_canonical = raw.rev == canonical.rev;
            let (classification, reasons) = if is_canonical {
                (Classification::Canonical, Vec::new())
            } else {
                classify_divergence(
                    raw,
                    &canonical,
                    canonical_is_non_flake,
                    &canonical_node_inputs,
                    canonical_ref.as_deref(),
                    flake,
                )
            };

            let aliased_by = graph
                .aliased_by
                .get(&raw.node_key)
                .cloned()
                .unwrap_or_default();

            if !is_canonical {
                match classification {
                    Classification::AccidentalDivergence => {
                        if let Some(target) = &canonical.follow_target {
                            candidate_divergences.push(CandidateDivergence {
                                component: component_name.clone(),
                                path: raw.path.clone(),
                                path_display: raw.path_display.clone(),
                                from_rev: raw.rev.clone(),
                                to_rev: canonical.rev.clone(),
                                follow_target: target.clone(),
                                classification,
                            });
                        }
                    }
                    Classification::IntentionalIsolation => {
                        if options.include_intentional {
                            if let Some(target) = &canonical.follow_target {
                                candidate_divergences.push(CandidateDivergence {
                                    component: component_name.clone(),
                                    path: raw.path.clone(),
                                    path_display: raw.path_display.clone(),
                                    from_rev: raw.rev.clone(),
                                    to_rev: canonical.rev.clone(),
                                    follow_target: target.clone(),
                                    classification,
                                });
                            }
                        } else {
                            skipped_intentional.push(SkippedIntentional {
                                component: component_name.clone(),
                                path: raw.path.clone(),
                                path_display: raw.path_display.clone(),
                                rev: raw.rev.clone(),
                                reasons: reasons.clone(),
                            });
                        }
                    }
                    Classification::Canonical => {}
                }
            }

            occurrences.push(HarborOccurrence {
                path: raw.path.clone(),
                path_display: raw.path_display.clone(),
                node_key: raw.node_key.clone(),
                rev: raw.rev.clone(),
                last_modified: raw.last_modified,
                source_type: raw.source_type.clone(),
                source_url: raw.source_url.clone(),
                original_ref: raw.original_ref.clone(),
                original_rev_pinned: raw.original_rev_pinned,
                submodules: raw.submodules,
                is_canonical,
                classification,
                reasons,
                aliased_by,
            });
        }

        let mut revisions: Vec<RevisionGroup> = revision_map
            .into_iter()
            .map(|(rev, (last_modified, mut paths))| {
                paths.sort();
                let is_canonical = rev == canonical.rev;
                RevisionGroup {
                    rev,
                    is_canonical,
                    last_modified,
                    paths,
                }
            })
            .collect();
        // Sort canonical revision first, then by newest last_modified, then by rev.
        revisions.sort_by(|a, b| {
            b.is_canonical
                .cmp(&a.is_canonical)
                .then_with(|| b.last_modified.cmp(&a.last_modified))
                .then_with(|| a.rev.cmp(&b.rev))
        });

        let (family, is_legacy_repo) = component_family(&component_name);
        all_components.push(ComponentGraphReport {
            component: component_name,
            family,
            is_legacy_repo,
            distinct_revisions,
            divergent,
            canonical,
            revisions,
            occurrences,
        });
    }

    if !options.components.is_empty() {
        let wanted: BTreeSet<&str> = options.components.iter().map(String::as_str).collect();
        all_components.retain(|c| wanted.contains(c.component.as_str()));
        candidate_divergences.retain(|c| wanted.contains(c.component.as_str()));
        skipped_intentional.retain(|s| wanted.contains(s.component.as_str()));
    }

    let (mut suggestions, mut subsumed_divergences) =
        build_minimal_suggestions(candidate_divergences, nodes, root_key, flake);

    // Any skipped intentional descendant of an emitted suggestion (e.g., an
    // old `harbor-android` inside an accidental `harbor-rs`) disappears once
    // its parent is aligned, so record it as subsumed rather than independent.
    skipped_intentional.retain(|item| {
        if let Some(parent) = suggestions
            .iter_mut()
            .find(|sug| is_strict_prefix(&sug.path, &item.path))
        {
            parent.subsumes.push(item.path_display.clone());
            subsumed_divergences += 1;
            false
        } else {
            true
        }
    });
    for sug in &mut suggestions {
        sug.subsumes.sort();
        sug.subsumes.dedup();
    }

    let total_harbor_components = all_components.len();
    let divergent_components = all_components.iter().filter(|c| c.divergent).count();
    let total_occurrences: usize = all_components.iter().map(|c| c.occurrences.len()).sum();
    let divergent_occurrences: usize = all_components
        .iter()
        .flat_map(|c| c.occurrences.iter())
        .filter(|o| !o.is_canonical)
        .count();
    let accidental_divergences: usize = all_components
        .iter()
        .flat_map(|c| c.occurrences.iter())
        .filter(|o| o.classification == Classification::AccidentalDivergence)
        .count();
    let intentional_isolations: usize = all_components
        .iter()
        .flat_map(|c| c.occurrences.iter())
        .filter(|o| o.classification == Classification::IntentionalIsolation)
        .count();
    let harbor_rs_revisions = all_components
        .iter()
        .find(|c| c.component == "harbor-rs")
        .map_or(0, |c| c.distinct_revisions);
    let harbor_meta_revisions = all_components
        .iter()
        .find(|c| c.component == "harbor-meta")
        .map_or(0, |c| c.distinct_revisions);

    if options.only_divergent {
        all_components.retain(|c| c.divergent);
    }

    let clean = accidental_divergences == 0 && divergent_components == 0;

    Ok(LockGraphReport {
        schema_version: SCHEMA_VERSION,
        lock_path: options.lock_path.display().to_string(),
        flake_path: options.flake_path.as_ref().map(|p| p.display().to_string()),
        summary: LockGraphSummary {
            total_harbor_components,
            divergent_components,
            total_occurrences,
            divergent_occurrences,
            accidental_divergences,
            intentional_isolations,
            minimal_suggestions: suggestions.len(),
            subsumed_divergences,
            harbor_rs_revisions,
            harbor_meta_revisions,
            clean,
        },
        components: all_components,
        suggestions,
        skipped_intentional,
        qualification: None,
    })
}

/// Format a human-readable lock-graph diagnostic report.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn format_human(report: &LockGraphReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Harbor Lock Graph: {}", report.lock_path);
    if let Some(flake) = &report.flake_path {
        let _ = writeln!(out, "Flake:            {flake}");
    }
    let s = &report.summary;
    let _ = writeln!(
        out,
        "Summary:          {} Harbor component(s), {} divergent ({} harbor-rs rev(s), {} harbor-meta rev(s))",
        s.total_harbor_components,
        s.divergent_components,
        s.harbor_rs_revisions,
        s.harbor_meta_revisions,
    );
    let _ = writeln!(
        out,
        "Divergences:      {} total ({} accidental, {} intentional isolation)",
        s.divergent_occurrences, s.accidental_divergences, s.intentional_isolations,
    );

    if report.components.is_empty() {
        let _ = writeln!(out, "\nNo matching Harbor components found.");
    }

    for comp in &report.components {
        let status = if comp.divergent { "DIVERGENT" } else { "clean" };
        let legacy = if comp.is_legacy_repo {
            format!(" [legacy of {}]", comp.family)
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "\n[{}] {}{} ({} rev(s), canonical: {} via {})",
            status,
            comp.component,
            legacy,
            comp.distinct_revisions,
            short_rev(&comp.canonical.rev),
            comp.canonical.path,
        );
        for occ in &comp.occurrences {
            let tag = match occ.classification {
                Classification::Canonical => "canonical  ",
                Classification::AccidentalDivergence => "accidental ",
                Classification::IntentionalIsolation => "intentional",
            };
            let alias_note = if occ.aliased_by.is_empty() {
                String::new()
            } else {
                format!(" [aliased by: {}]", occ.aliased_by.join(", "))
            };
            let _ = writeln!(
                out,
                "  {tag}  {}  {}  (node {}){alias_note}",
                short_rev(&occ.rev),
                occ.path_display,
                occ.node_key,
            );
            for reason in &occ.reasons {
                let _ = writeln!(
                    out,
                    "               reason [{}]: {}",
                    reason.code, reason.detail
                );
            }
        }
    }

    if !report.suggestions.is_empty() {
        let _ = writeln!(
            out,
            "\nMinimal follows suggestions ({}, subsuming {} nested divergence(s)):",
            report.suggestions.len(),
            s.subsumed_divergences,
        );
        for sug in &report.suggestions {
            let compat = if sug.compatible_with_flake_nix {
                ""
            } else {
                " [verify root input in flake.nix]"
            };
            let _ = writeln!(out, "  {}{compat}", sug.nix_expr);
            if sug.flake_nix_placement.snippet != sug.nix_expr {
                let _ = writeln!(
                    out,
                    "    in {} {{ ... }}: {}",
                    sug.flake_nix_placement.container, sug.flake_nix_placement.snippet,
                );
            }
            if !sug.subsumes.is_empty() {
                let _ = writeln!(out, "    subsumes: {}", sug.subsumes.join(", "));
            }
        }
    } else if s.accidental_divergences == 0 {
        let _ = writeln!(out, "\nNo accidental Harbor divergence detected.");
    }

    if !report.skipped_intentional.is_empty() {
        let _ = writeln!(
            out,
            "\nSkipped intentional isolations ({}; pass --include-intentional to include):",
            report.skipped_intentional.len(),
        );
        for item in &report.skipped_intentional {
            let codes: Vec<&str> = item.reasons.iter().map(|r| r.code.as_str()).collect();
            let _ = writeln!(
                out,
                "  {} ({}) [{}]",
                item.path_display,
                short_rev(&item.rev),
                codes.join(", "),
            );
        }
    }

    if let Some(qual) = &report.qualification {
        let _ = writeln!(out, "\nQualification ({}, {}):", qual.mode, qual.system);
        let _ = writeln!(
            out,
            "  status: {} (safe_to_recommend={})",
            qual.status, qual.safe_to_recommend
        );
        let _ = writeln!(
            out,
            "  outputs: {} evaluated, {} unchanged, {} drvPath changed, {} regressed",
            qual.outputs.evaluated,
            qual.outputs.unchanged,
            qual.outputs.changed.len(),
            qual.outputs.regressed.len(),
        );
        for changed in &qual.outputs.changed {
            let _ = writeln!(out, "    changed: {}", changed.attr);
        }
        for regressed in &qual.outputs.regressed {
            let _ = writeln!(out, "    regressed: {}", regressed.attr);
        }
        for note in &qual.notes {
            let _ = writeln!(out, "  note: {note}");
        }
    } else if !report.suggestions.is_empty() {
        let _ = writeln!(
            out,
            "\nNote: Qualification was not run. Re-run with `--qualify` to verify alignment in an isolated copy before editing flake.nix."
        );
    }

    out
}

fn short_rev(rev: &str) -> &str {
    rev.get(..12).unwrap_or(rev)
}

// ---------------------------------------------------------------------------
// Lockfile traversal & Harbor identification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct HarborIdentity {
    repo: String,
    source_type: String,
    source_url: Option<String>,
}

#[derive(Debug, Clone)]
struct RawOccurrence {
    identity: HarborIdentity,
    path: Vec<String>,
    path_display: String,
    node_key: String,
    rev: String,
    last_modified: Option<i64>,
    source_type: String,
    source_url: Option<String>,
    original_ref: Option<String>,
    original_rev_pinned: bool,
    submodules: bool,
    node_inputs: BTreeSet<String>,
    is_non_flake: bool,
}

struct TraversedGraph {
    harbor_occurrences: Vec<RawOccurrence>,
    /// `target_node_key -> sorted list of alias paths (`a/b`) that follow it`
    aliased_by: BTreeMap<String, Vec<String>>,
    /// `root_input_name -> resolved target_node_key` for root-level `follows` edges.
    root_aliases: BTreeMap<String, String>,
}

fn traverse_lock(nodes: &Map<String, Value>, root_key: &str) -> TraversedGraph {
    let mut harbor_occurrences = Vec::new();
    let mut aliased_by: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut root_aliases: BTreeMap<String, String> = BTreeMap::new();

    // First record root-level `follows` aliases.
    if let Some(root_inputs) = nodes
        .get(root_key)
        .and_then(|n| n.get("inputs"))
        .and_then(Value::as_object)
    {
        for (name, target) in root_inputs {
            if let Some(follows_arr) = target.as_array()
                && let Some(resolved) = resolve_follows_array(nodes, root_key, follows_arr)
            {
                root_aliases.insert(name.clone(), resolved.clone());
                aliased_by.entry(resolved).or_default().insert(name.clone());
            }
        }
    }

    // BFS over string-valued edges (owned lock entries), tracking active
    // ancestors per traversal path so shared diamond nodes are visited through
    // every incoming path without entering cycles.
    let mut queue: VecDeque<(String, Vec<String>, BTreeSet<String>)> = VecDeque::new();
    let mut root_ancestors = BTreeSet::new();
    root_ancestors.insert(root_key.to_owned());
    queue.push_back((root_key.to_owned(), Vec::new(), root_ancestors));

    while let Some((current_key, current_path, ancestors)) = queue.pop_front() {
        let Some(inputs) = nodes
            .get(&current_key)
            .and_then(|n| n.get("inputs"))
            .and_then(Value::as_object)
        else {
            continue;
        };

        let mut edge_names: Vec<&String> = inputs.keys().collect();
        edge_names.sort();

        for edge_name in edge_names {
            let value = &inputs[edge_name];
            let mut next_path = current_path.clone();
            next_path.push(edge_name.clone());
            let next_display = next_path.join("/");

            if let Some(target_key) = value.as_str() {
                if let Some(target_node) = nodes.get(target_key).and_then(Value::as_object) {
                    if let Some(identity) = identify_harbor_node(target_node) {
                        let locked = target_node.get("locked").and_then(Value::as_object);
                        let original = target_node.get("original").and_then(Value::as_object);
                        let rev = locked
                            .and_then(|l| l.get("rev").and_then(Value::as_str))
                            .or_else(|| {
                                locked.and_then(|l| l.get("narHash").and_then(Value::as_str))
                            })
                            .unwrap_or("unknown")
                            .to_owned();
                        let last_modified =
                            locked.and_then(|l| l.get("lastModified").and_then(Value::as_i64));
                        let original_ref_val = original_ref(target_node);
                        let original_rev_pinned = original
                            .is_some_and(|o| o.get("rev").and_then(Value::as_str).is_some());
                        let submodules = locked
                            .and_then(|l| l.get("submodules").and_then(Value::as_bool))
                            .or_else(|| {
                                original.and_then(|o| o.get("submodules").and_then(Value::as_bool))
                            })
                            .unwrap_or(false);
                        let is_non_flake =
                            target_node.get("flake").and_then(Value::as_bool) == Some(false);

                        harbor_occurrences.push(RawOccurrence {
                            source_type: identity.source_type.clone(),
                            source_url: identity.source_url.clone(),
                            identity,
                            path: next_path.clone(),
                            path_display: next_display,
                            node_key: target_key.to_owned(),
                            rev,
                            last_modified,
                            original_ref: original_ref_val,
                            original_rev_pinned,
                            submodules,
                            node_inputs: node_input_keys(target_node),
                            is_non_flake,
                        });
                    }

                    if !ancestors.contains(target_key) && next_path.len() < 16 {
                        let mut next_ancestors = ancestors.clone();
                        next_ancestors.insert(target_key.to_owned());
                        queue.push_back((target_key.to_owned(), next_path, next_ancestors));
                    }
                }
            } else if let Some(follows_arr) = value.as_array()
                && !current_path.is_empty()
                && let Some(resolved) = resolve_follows_array(nodes, root_key, follows_arr)
            {
                aliased_by.entry(resolved).or_default().insert(next_display);
            }
        }
    }

    TraversedGraph {
        harbor_occurrences,
        aliased_by: aliased_by
            .into_iter()
            .map(|(k, set)| (k, set.into_iter().collect()))
            .collect(),
        root_aliases,
    }
}

pub(crate) fn resolve_follows_array(
    nodes: &Map<String, Value>,
    root_key: &str,
    follows: &[Value],
) -> Option<String> {
    let segments: Vec<&str> = follows.iter().filter_map(Value::as_str).collect();
    if segments.len() != follows.len() {
        return None;
    }
    resolve_path_segments(nodes, root_key, &segments, 0)
}

fn resolve_path_segments(
    nodes: &Map<String, Value>,
    root_key: &str,
    segments: &[&str],
    depth: usize,
) -> Option<String> {
    if depth > 32 || segments.is_empty() {
        return None;
    }
    let mut current = root_key.to_owned();
    for seg in segments {
        let target = nodes.get(&current)?.get("inputs")?.as_object()?.get(*seg)?;
        if let Some(node_key) = target.as_str() {
            current = node_key.to_owned();
        } else {
            let arr = target.as_array()?;
            let nested: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            if nested.len() != arr.len() {
                return None;
            }
            current = resolve_path_segments(nodes, root_key, &nested, depth + 1)?;
        }
    }
    Some(current)
}

fn node_input_keys(node: &Map<String, Value>) -> BTreeSet<String> {
    node.get("inputs")
        .and_then(Value::as_object)
        .map(|inputs| inputs.keys().cloned().collect())
        .unwrap_or_default()
}

fn original_ref(node: &Map<String, Value>) -> Option<String> {
    node.get("original")
        .and_then(Value::as_object)
        .and_then(|o| o.get("ref"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn identify_harbor_node(node: &Map<String, Value>) -> Option<HarborIdentity> {
    let locked = node.get("locked").and_then(Value::as_object);
    let original = node.get("original").and_then(Value::as_object);

    let source_type = locked
        .and_then(|l| l.get("type").and_then(Value::as_str))
        .or_else(|| original.and_then(|o| o.get("type").and_then(Value::as_str)))
        .unwrap_or("unknown")
        .to_owned();

    // Case 1: forge-typed node (`github`, `gitlab`, `sourcehut`) with owner & repo
    let owner = locked
        .and_then(|l| l.get("owner").and_then(Value::as_str))
        .or_else(|| original.and_then(|o| o.get("owner").and_then(Value::as_str)));
    let repo = locked
        .and_then(|l| l.get("repo").and_then(Value::as_str))
        .or_else(|| original.and_then(|o| o.get("repo").and_then(Value::as_str)));

    if let (Some(owner), Some(repo)) = (owner, repo)
        && owner.eq_ignore_ascii_case("caniko")
        && is_harbor_repo_name(repo)
    {
        return Some(HarborIdentity {
            repo: repo.to_owned(),
            source_url: Some(format!("{source_type}:{owner}/{repo}")),
            source_type,
        });
    }

    // Case 2: URL-based node (`git`, `mercurial`, `tarball`, etc.)
    let url = locked
        .and_then(|l| l.get("url").and_then(Value::as_str))
        .or_else(|| original.and_then(|o| o.get("url").and_then(Value::as_str)));

    if let Some(url) = url
        && let Some((parsed_owner, parsed_repo)) = parse_owner_repo_from_url(url)
        && parsed_owner.eq_ignore_ascii_case("caniko")
        && is_harbor_repo_name(&parsed_repo)
    {
        return Some(HarborIdentity {
            repo: parsed_repo,
            source_type,
            source_url: Some(url.to_owned()),
        });
    }

    None
}

fn is_harbor_repo_name(repo: &str) -> bool {
    repo == "harbor" || repo.starts_with("harbor-") || repo.ends_with("-harbor")
}

fn parse_owner_repo_from_url(url: &str) -> Option<(String, String)> {
    let without_query = url.split('?').next().unwrap_or(url);
    let without_fragment = without_query.split('#').next().unwrap_or(without_query);

    let path = if let Some((_, rest)) = without_fragment.split_once("://") {
        // `https://host/owner/repo.git` or `ssh://git@host/owner/repo.git`
        rest.split_once('/').map(|(_, p)| p)?
    } else if let Some((_, rest)) = without_fragment.split_once(':') {
        // `git@host:owner/repo.git`
        rest
    } else {
        return None;
    };

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }
    let owner = segments[segments.len() - 2];
    let repo = segments[segments.len() - 1]
        .strip_suffix(".git")
        .unwrap_or(segments[segments.len() - 1]);
    Some((owner.to_owned(), repo.to_owned()))
}

fn component_family(repo: &str) -> (String, bool) {
    if let Some(prefix) = repo.strip_suffix("-harbor") {
        (format!("harbor-{prefix}"), true)
    } else {
        (repo.to_owned(), false)
    }
}

// ---------------------------------------------------------------------------
// Canonical target selection & intentional-vs-accidental classification
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn select_canonical(
    component: &str,
    occurrences: &[RawOccurrence],
    root_aliases: &BTreeMap<String, String>,
    root_harbor_inputs: &BTreeSet<String>,
    flake: Option<&FlakeNixInfo>,
) -> CanonicalTarget {
    // Prefer flake occurrences over source-only (`flake = false`) inputs so
    // flake consumers are never directed to follow a raw source attrset.
    let flake_occs: Vec<&RawOccurrence> =
        occurrences.iter().filter(|occ| !occ.is_non_flake).collect();
    let pool: Vec<&RawOccurrence> = if flake_occs.is_empty() {
        occurrences.iter().collect()
    } else {
        flake_occs
    };

    // Priority 1: Direct root input (depth == 1).
    let mut direct: Vec<&RawOccurrence> = pool
        .iter()
        .copied()
        .filter(|occ| occ.path.len() == 1)
        .collect();
    if !direct.is_empty() {
        direct.sort_by(|a, b| {
            let a_exact = a.path[0] == component;
            let b_exact = b.path[0] == component;
            b_exact
                .cmp(&a_exact)
                .then_with(|| b.last_modified.cmp(&a.last_modified))
                .then_with(|| a.path_display.cmp(&b.path_display))
        });
        let chosen = direct[0];
        return CanonicalTarget {
            rev: chosen.rev.clone(),
            path: chosen.path_display.clone(),
            node_key: chosen.node_key.clone(),
            follow_target: Some(chosen.path[0].clone()),
            selection_reason: "direct_root_input".to_owned(),
            last_modified: chosen.last_modified,
        };
    }

    // Priority 2: Root `follows` alias pointing to one of these occurrences.
    let mut alias_matches: Vec<(&String, &RawOccurrence)> = Vec::new();
    for (alias_name, target_key) in root_aliases {
        let alias_is_non_flake = flake.is_some_and(|info| {
            info.spec_for(std::slice::from_ref(alias_name))
                .is_some_and(|spec| spec.is_non_flake)
        });
        if alias_is_non_flake {
            continue;
        }
        if let Some(occ) = pool.iter().copied().find(|o| o.node_key == *target_key) {
            alias_matches.push((alias_name, occ));
        }
    }
    if !alias_matches.is_empty() {
        alias_matches.sort_by(|(a_name, a_occ), (b_name, b_occ)| {
            let a_exact = a_name.as_str() == component;
            let b_exact = b_name.as_str() == component;
            b_exact
                .cmp(&a_exact)
                .then_with(|| b_occ.last_modified.cmp(&a_occ.last_modified))
                .then_with(|| a_name.cmp(b_name))
        });
        let (alias_name, chosen) = alias_matches[0];
        return CanonicalTarget {
            rev: chosen.rev.clone(),
            path: chosen.path_display.clone(),
            node_key: chosen.node_key.clone(),
            follow_target: Some(alias_name.clone()),
            selection_reason: "root_follows_alias".to_owned(),
            last_modified: chosen.last_modified,
        };
    }

    // Priority 3: Child of a canonical root Harbor input (e.g. `harbor-rs/harbor-meta`).
    let mut root_harbor_children: Vec<&RawOccurrence> = pool
        .iter()
        .copied()
        .filter(|occ| occ.path.len() == 2 && root_harbor_inputs.contains(&occ.path[0]))
        .collect();
    if !root_harbor_children.is_empty() {
        root_harbor_children.sort_by(|a, b| {
            b.last_modified
                .cmp(&a.last_modified)
                .then_with(|| a.path_display.cmp(&b.path_display))
        });
        let chosen = root_harbor_children[0];
        return CanonicalTarget {
            rev: chosen.rev.clone(),
            path: chosen.path_display.clone(),
            node_key: chosen.node_key.clone(),
            follow_target: Some(chosen.path_display.clone()),
            selection_reason: "canonical_root_child".to_owned(),
            last_modified: chosen.last_modified,
        };
    }

    // Priority 4: Shallowest transitive occurrence, breaking ties by highest
    // frequency of revision, then newest lastModified, then path name.
    let mut rev_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for occ in &pool {
        *rev_counts.entry(occ.rev.as_str()).or_default() += 1;
    }
    let mut sorted: Vec<&RawOccurrence> = pool;
    sorted.sort_by(|a, b| {
        a.path
            .len()
            .cmp(&b.path.len())
            .then_with(|| {
                rev_counts
                    .get(b.rev.as_str())
                    .cmp(&rev_counts.get(a.rev.as_str()))
            })
            .then_with(|| b.last_modified.cmp(&a.last_modified))
            .then_with(|| a.path_display.cmp(&b.path_display))
    });
    let chosen = sorted[0];
    CanonicalTarget {
        rev: chosen.rev.clone(),
        path: chosen.path_display.clone(),
        node_key: chosen.node_key.clone(),
        follow_target: Some(chosen.path_display.clone()),
        selection_reason: "shallowest_transitive".to_owned(),
        last_modified: chosen.last_modified,
    }
}

#[allow(clippy::too_many_lines)]
fn classify_divergence(
    occ: &RawOccurrence,
    canonical: &CanonicalTarget,
    canonical_is_non_flake: bool,
    canonical_node_inputs: &BTreeSet<String>,
    canonical_ref: Option<&str>,
    flake: Option<&FlakeNixInfo>,
) -> (Classification, Vec<ClassificationReason>) {
    let mut intentional_reasons = Vec::new();

    // 0. Source-only (`flake = false`) vs flake evaluation boundary.
    if occ.is_non_flake != canonical_is_non_flake {
        intentional_reasons.push(ClassificationReason {
            code: "source_only_input_boundary".to_owned(),
            detail: if occ.is_non_flake {
                format!(
                    "`{}` is a source-only (`flake = false`) input and cannot be aligned with flake input `{}`",
                    occ.path_display, canonical.path
                )
            } else {
                format!(
                    "`{}` is a flake input and cannot follow source-only (`flake = false`) input `{}`",
                    occ.path_display, canonical.path
                )
            },
        });
    }
    // 1. Multiple direct root inputs for the same component (e.g. `harbor-rs-legacy`).
    if occ.path.len() == 1 {
        intentional_reasons.push(ClassificationReason {
            code: "multiple_root_pins".to_owned(),
            detail: format!(
                "direct root input `{}` pins a separate `{}` revision alongside `{}`",
                occ.path[0], occ.identity.repo, canonical.path
            ),
        });
    }

    // 2. Explicit nested `.url` override in consumer `flake.nix`.
    if let Some(flake_info) = flake {
        if let Some(spec) = flake_info.spec_for(&occ.path)
            && spec.is_nested_override
        {
            intentional_reasons.push(ClassificationReason {
                code: "explicit_flake_nix_override".to_owned(),
                detail: format!(
                    "consumer flake.nix explicitly overrides `{}` with a dedicated URL",
                    occ.path_display
                ),
            });
        }

        // 3. Adjacent isolation comment in consumer `flake.nix` on this path or any
        // non-following ancestor.
        for prefix_len in 1..=occ.path.len() {
            let prefix = &occ.path[..prefix_len];
            if let Some(spec) = flake_info.spec_for(prefix)
                && let Some(comment) = find_isolation_comment(&spec.comments)
            {
                intentional_reasons.push(ClassificationReason {
                    code: "commented_isolation".to_owned(),
                    detail: format!(
                        "flake.nix comment on `{}` signals intentional isolation: \"{comment}\"",
                        prefix.join("/")
                    ),
                });
                break;
            }
        }
    }

    // 4. Legacy pre-rename repository (`rs-harbor`, `meta-harbor`, etc.).
    let (_, is_legacy_repo) = component_family(&occ.identity.repo);
    if is_legacy_repo {
        intentional_reasons.push(ClassificationReason {
            code: "legacy_repo_boundary".to_owned(),
            detail: format!(
                "locks legacy pre-rename repository `{}` (major-version / rename boundary)",
                occ.identity.repo
            ),
        });
    }

    // 5. Legacy pre-rename input edge name targeting a renamed component
    // (e.g. `.../rs-harbor` overridden to `caniko/harbor-rs`).
    if !is_legacy_repo
        && let Some(edge_name) = occ.path.last()
        && edge_name.ends_with("-harbor")
    {
        intentional_reasons.push(ClassificationReason {
            code: "legacy_edge_name".to_owned(),
            detail: format!(
                "input edge `{edge_name}` uses a pre-rename Harbor name for `{}`",
                occ.identity.repo
            ),
        });
    }

    // 6. Structural / major API-era boundary (`meta-harbor`-only vs `harbor-meta` era).
    let canonical_modern_meta = canonical_node_inputs.contains("harbor-meta");
    let canonical_legacy_only_meta =
        canonical_node_inputs.contains("meta-harbor") && !canonical_modern_meta;
    let occ_modern_meta = occ.node_inputs.contains("harbor-meta");
    let occ_legacy_only_meta = occ.node_inputs.contains("meta-harbor") && !occ_modern_meta;
    if (canonical_modern_meta && occ_legacy_only_meta)
        || (canonical_legacy_only_meta && occ_modern_meta)
    {
        intentional_reasons.push(ClassificationReason {
            code: "major_era_mismatch".to_owned(),
            detail: format!(
                "`{}` belongs to a different Harbor dependency era (`meta-harbor` vs `harbor-meta`) than canonical `{}`",
                occ.path_display, canonical.path
            ),
        });
    }

    // 7. Deliberate non-default branch pin (`feat/...`, `release/...`, etc.).
    if let Some(ref_name) = &occ.original_ref
        && !is_default_branch_ref(ref_name)
        && canonical_ref != Some(ref_name.as_str())
    {
        intentional_reasons.push(ClassificationReason {
            code: "non_default_branch_pin".to_owned(),
            detail: format!(
                "`{}` pins non-default branch `{ref_name}` (canonical ref: {})",
                occ.path_display,
                canonical_ref.unwrap_or("default")
            ),
        });
    }

    // 8. Explicit commit revision pin (`original.rev` set in flake.lock).
    if occ.original_rev_pinned {
        intentional_reasons.push(ClassificationReason {
            code: "explicit_rev_pin".to_owned(),
            detail: format!(
                "`{}` explicitly pins revision `{}` in its original flake input specification",
                occ.path_display,
                short_rev(&occ.rev)
            ),
        });
    }

    if !intentional_reasons.is_empty() {
        return (Classification::IntentionalIsolation, intentional_reasons);
    }

    let root_ancestor = occ.path.first().map_or("root", String::as_str);
    (
        Classification::AccidentalDivergence,
        vec![ClassificationReason {
            code: "transitive_unpinned_drift".to_owned(),
            detail: format!(
                "transitive input under `{root_ancestor}` locks a different `{}` revision without a follows edge or isolation signal",
                occ.identity.repo
            ),
        }],
    )
}

fn find_isolation_comment(comments: &[String]) -> Option<String> {
    if comments.is_empty() {
        return None;
    }
    let joined = comments.join(" ");
    let lower = joined.to_ascii_lowercase();
    if ISOLATION_COMMENT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        Some(joined)
    } else {
        None
    }
}

fn is_default_branch_ref(ref_name: &str) -> bool {
    DEFAULT_BRANCH_REFS.contains(&ref_name)
}

// ---------------------------------------------------------------------------
// Minimal, cycle-free, flake.nix-compatible suggestion builder
// ---------------------------------------------------------------------------

struct CandidateDivergence {
    component: String,
    path: Vec<String>,
    path_display: String,
    from_rev: String,
    to_rev: String,
    follow_target: String,
    classification: Classification,
}

fn build_minimal_suggestions(
    mut candidates: Vec<CandidateDivergence>,
    nodes: &Map<String, Value>,
    root_key: &str,
    flake: Option<&FlakeNixInfo>,
) -> (Vec<FollowsSuggestion>, usize) {
    // Shortest paths first so parent suggestions subsume descendant Harbor inputs
    // (e.g., aligning `fleetix/harbor-rs` subsumes `fleetix/harbor-rs/harbor-meta`).
    candidates.sort_by(|a, b| {
        a.path
            .len()
            .cmp(&b.path.len())
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut suggestions: Vec<FollowsSuggestion> = Vec::new();
    let mut proposed_follows: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
    let mut subsumed_count = 0usize;
    for cand in candidates {
        // Direct root inputs cannot be fixed with `inputs.<x>.inputs.<y>.follows`.
        if cand.path.len() < 2 {
            continue;
        }

        // Check if an already-selected ancestor suggestion subsumes this path.
        if let Some(parent) = suggestions
            .iter_mut()
            .find(|sug| is_strict_prefix(&sug.path, &cand.path))
        {
            parent.subsumes.push(cand.path_display);
            subsumed_count += 1;
            continue;
        }

        // Guard against self-follows and cycles against the combined original + proposed follows graph.
        let target_segments: Vec<String> =
            cand.follow_target.split('/').map(str::to_owned).collect();
        if would_create_cycle(
            &cand.path,
            &target_segments,
            nodes,
            root_key,
            &proposed_follows,
        ) {
            continue;
        }
        // Never cross the flake vs source-only (`flake = false`) boundary:
        // pointing a flake input at a source-only target drops flake outputs
        // (such as `.lib` / `.packages`), and vice versa changes evaluation.
        let source_is_non_flake = path_is_non_flake(&cand.path, nodes, root_key, flake);
        let target_is_non_flake = path_is_non_flake(&target_segments, nodes, root_key, flake);
        if source_is_non_flake != target_is_non_flake {
            continue;
        }

        let root_is_non_flake = path_is_non_flake(&cand.path[..1], nodes, root_key, flake);
        let (compatible, placement) = if let Some(info) = flake {
            let root_declared = info.declares_root_input(&cand.path[0]);
            let target_root_declared = target_segments
                .first()
                .is_some_and(|root| info.declares_root_input(root));
            let placement = info.plan_follows_placement(&cand.path, &cand.follow_target);
            (
                root_declared && !root_is_non_flake && target_root_declared,
                placement,
            )
        } else {
            let mut rel = to_nix_input_attr_path(&cand.path)
                .into_iter()
                .map(|s| format_nix_attr(&s))
                .collect::<Vec<_>>();
            rel.push("follows".to_owned());
            let snippet = format!(
                "{} = \"{}\";",
                rel.join("."),
                escape_nix_string(&cand.follow_target)
            );
            (
                !root_is_non_flake,
                FlakeNixPlacement {
                    container: "inputs".to_owned(),
                    snippet,
                    requires_removing_url_override: false,
                },
            )
        };

        let nix_expr = format_full_follows_expr(&cand.path, &cand.follow_target);
        proposed_follows.insert(cand.path.clone(), target_segments);
        suggestions.push(FollowsSuggestion {
            component: cand.component,
            path: cand.path,
            path_display: cand.path_display,
            from_rev: cand.from_rev,
            to_rev: cand.to_rev,
            follow_target: cand.follow_target,
            nix_expr,
            flake_nix_placement: placement,
            classification: cand.classification,
            compatible_with_flake_nix: compatible,
            subsumes: Vec::new(),
        });
    }

    for sug in &mut suggestions {
        sug.subsumes.sort();
    }
    suggestions.sort_by(|a, b| a.path.cmp(&b.path));

    (suggestions, subsumed_count)
}

fn path_is_non_flake(
    path: &[String],
    nodes: &Map<String, Value>,
    root_key: &str,
    flake: Option<&FlakeNixInfo>,
) -> bool {
    if flake.is_some_and(|info| info.spec_for(path).is_some_and(|spec| spec.is_non_flake)) {
        return true;
    }
    let segments: Vec<&str> = path.iter().map(String::as_str).collect();
    resolve_path_segments(nodes, root_key, &segments, 0)
        .and_then(|key| nodes.get(&key))
        .and_then(|node| node.get("flake"))
        .and_then(Value::as_bool)
        == Some(false)
}

fn is_strict_prefix(prefix: &[String], full: &[String]) -> bool {
    prefix.len() < full.len() && full.starts_with(prefix)
}

fn would_create_cycle(
    source_path: &[String],
    target_path: &[String],
    nodes: &Map<String, Value>,
    root_key: &str,
    proposed: &BTreeMap<Vec<String>, Vec<String>>,
) -> bool {
    if source_path == target_path
        || target_path.starts_with(source_path)
        || source_path.starts_with(target_path)
    {
        return true;
    }

    let mut combined = proposed.clone();
    combined.insert(source_path.to_vec(), target_path.to_vec());

    // Verify that neither the candidate nor any previously accepted override
    // resolves back onto itself or enters a follows cycle in the combined graph.
    for (edge_source, edge_target) in &combined {
        if path_creates_cycle(edge_source, edge_target, nodes, root_key, &combined) {
            return true;
        }
    }

    false
}

fn path_creates_cycle(
    source_path: &[String],
    target_path: &[String],
    nodes: &Map<String, Value>,
    root_key: &str,
    combined_proposed: &BTreeMap<Vec<String>, Vec<String>>,
) -> bool {
    let mut current_segments: Vec<String> = target_path.to_vec();
    let mut seen_paths: BTreeSet<Vec<String>> = BTreeSet::new();
    seen_paths.insert(source_path.to_vec());
    seen_paths.insert(current_segments.clone());

    for _ in 0..32 {
        let mut cur_node = root_key.to_owned();
        let mut redirected = false;
        for idx in 0..current_segments.len() {
            let prefix = &current_segments[..=idx];
            if let Some(override_target) = combined_proposed.get(prefix) {
                let mut next = override_target.clone();
                next.extend_from_slice(&current_segments[idx + 1..]);
                if next == source_path
                    || next.starts_with(source_path)
                    || source_path.starts_with(&next)
                    || !seen_paths.insert(next.clone())
                {
                    return true;
                }
                current_segments = next;
                redirected = true;
                break;
            }

            let Some(edge) = nodes
                .get(&cur_node)
                .and_then(|n| n.get("inputs"))
                .and_then(Value::as_object)
                .and_then(|inputs| inputs.get(&current_segments[idx]))
            else {
                return false;
            };
            if let Some(next_key) = edge.as_str() {
                cur_node = next_key.to_owned();
            } else if let Some(arr) = edge.as_array() {
                let mut next: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                next.extend_from_slice(&current_segments[idx + 1..]);
                if next == source_path
                    || next.starts_with(source_path)
                    || source_path.starts_with(&next)
                    || !seen_paths.insert(next.clone())
                {
                    return true;
                }
                current_segments = next;
                redirected = true;
                break;
            } else {
                return false;
            }
        }
        if !redirected {
            return false;
        }
    }

    // Exhausted redirect budget: conservatively treat as cyclic.
    true
}
