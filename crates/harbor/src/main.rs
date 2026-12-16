use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use harbor_cli::align::{AlignReport, align_locks};
use harbor_cli::bump::{BumpOptions, BumpReport, bump};
use harbor_cli::lock_graph::{
    AnalyzeOptions, analyze_lock_file, format_human, resolve_target_paths,
};
use harbor_cli::mcp;
use harbor_cli::qualify::{QualifyMode, QualifyOptions, default_nix_system, qualify_report};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum CliQualifyMode {
    /// Evaluate packages/checks/devShells drvPaths and run `nix flake check --no-build`
    Eval,
    /// Evaluate drvPaths and run full `nix flake check` (builds checks)
    Check,
}

impl From<CliQualifyMode> for QualifyMode {
    fn from(value: CliQualifyMode) -> Self {
        match value {
            CliQualifyMode::Eval => Self::Eval,
            CliQualifyMode::Check => Self::Check,
        }
    }
}
#[derive(Parser)]
#[command(name = "harbor", version, about = "Harbor superproject maintenance")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Align component locks with the root flake.lock
    AlignLocks {
        /// Report drift and exit non-zero instead of writing
        #[arg(long)]
        check: bool,
        /// Harbor superproject checkout
        #[arg(long)]
        root: Option<PathBuf>,
        /// Root inputs to align (default: every shared input)
        #[arg(value_name = "INPUT")]
        inputs: Vec<String>,
    },
    /// Diagnose Harbor input divergence in a consumer flake.lock
    LockGraph {
        /// Consumer checkout directory or path to flake.lock (default: .)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Explicit consumer flake.nix path (default: sibling flake.nix if present)
        #[arg(long)]
        flake: Option<PathBuf>,
        /// Ignore sibling flake.nix even when present
        #[arg(long)]
        no_flake: bool,
        /// Filter report to specific Harbor component repo name(s)
        #[arg(long = "component", value_name = "NAME")]
        components: Vec<String>,
        /// Only include divergent components in the components list
        #[arg(long)]
        only_divergent: bool,
        /// Also generate suggestions for likely intentional isolations
        #[arg(long)]
        include_intentional: bool,
        /// Print one stable JSON object suitable for Canix fleet aggregation
        #[arg(long)]
        json: bool,
        /// Exit non-zero if accidental divergence exists (or if --qualify fails)
        #[arg(long)]
        check: bool,
        /// Non-destructively test proposed alignment in an isolated temporary copy
        #[arg(long)]
        qualify: bool,
        /// Qualification depth when --qualify is enabled
        #[arg(long, value_enum, default_value_t = CliQualifyMode::Eval)]
        qualify_mode: CliQualifyMode,
        /// Target Nix system for qualification (default: host system)
        #[arg(long)]
        system: Option<String>,
        /// Restrict qualification eval to specific output(s), e.g. packages.default
        #[arg(long = "attr", value_name = "CATEGORY.NAME")]
        attrs: Vec<String>,
    },
    /// Move a root flake input to a new revision
    Bump {
        /// Root input name, for example nixpkgs
        input: String,
        /// Target 40-character lowercase hex revision
        #[arg(long)]
        rev: String,
        /// Harbor superproject checkout (default: the current git toplevel)
        #[arg(long)]
        root: Option<PathBuf>,
        /// Branch name (default: build/<input>-<rev7>)
        #[arg(long)]
        branch: Option<String>,
        /// Push each branch to origin
        #[arg(long)]
        push: bool,
        /// Open a pull request for each branch
        #[arg(long)]
        pr: bool,
        /// Print the plan without writing or running nix/git mutations
        #[arg(long)]
        plan: bool,
        /// Print one JSON object
        #[arg(long)]
        json: bool,
    },
    /// Serve Harbor operations over MCP on stdio
    Mcp {
        /// Harbor superproject checkout; tool arguments cannot change it
        #[arg(long)]
        root: PathBuf,
        /// Allow clients to push branches and open pull requests
        #[arg(long)]
        allow_publish: bool,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("harbor: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
    match Cli::parse().command {
        Command::AlignLocks {
            check,
            root,
            inputs,
        } => align_command(check, root, &inputs),
        Command::LockGraph {
            path,
            flake,
            no_flake,
            components,
            only_divergent,
            include_intentional,
            json,
            check,
            qualify,
            qualify_mode,
            system,
            attrs,
        } => lock_graph_command(LockGraphCliArgs {
            path,
            flake,
            no_flake,
            components,
            only_divergent,
            include_intentional,
            json,
            check,
            qualify,
            qualify_mode: qualify_mode.into(),
            system,
            attrs,
        }),
        Command::Bump {
            input,
            rev,
            root,
            branch,
            push,
            pr,
            plan,
            json,
        } => {
            let options = BumpOptions {
                root: resolve_root(root)?,
                input,
                rev,
                branch,
                push,
                pr,
                plan,
            };
            let report = bump(&options)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_bump(&report);
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Mcp {
            root,
            allow_publish,
        } => {
            mcp::serve(root, allow_publish)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn align_command(check: bool, root: Option<PathBuf>, inputs: &[String]) -> Result<ExitCode> {
    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let report = align_locks(&root, inputs, !check)?;
    print_align(&report);
    if check && !report.is_clean() {
        return Ok(ExitCode::from(1));
    }
    Ok(ExitCode::SUCCESS)
}
#[allow(clippy::struct_excessive_bools)]
struct LockGraphCliArgs {
    path: PathBuf,
    flake: Option<PathBuf>,
    no_flake: bool,
    components: Vec<String>,
    only_divergent: bool,
    include_intentional: bool,
    json: bool,
    check: bool,
    qualify: bool,
    qualify_mode: QualifyMode,
    system: Option<String>,
    attrs: Vec<String>,
}

fn lock_graph_command(args: LockGraphCliArgs) -> Result<ExitCode> {
    if args.qualify && args.no_flake {
        bail!(
            "--qualify cannot be combined with --no-flake because qualification patches and evaluates flake.nix"
        );
    }
    let (lock_path, flake_path) =
        resolve_target_paths(&args.path, args.flake.as_deref(), args.no_flake)?;
    let options = AnalyzeOptions {
        lock_path: lock_path.clone(),
        flake_path,
        components: args.components.clone(),
        only_divergent: args.only_divergent,
        include_intentional: args.include_intentional,
    };
    let mut report = analyze_lock_file(&options)?;

    if args.qualify {
        let consumer_dir = lock_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        let qualify_opts = QualifyOptions {
            consumer_dir,
            mode: args.qualify_mode,
            system: args.system.unwrap_or_else(default_nix_system),
            attrs: args.attrs,
            components: args.components,
        };
        report.qualification = Some(qualify_report(&report, &qualify_opts)?);
    }

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", format_human(&report));
    }

    if args.check {
        if let Some(qual) = &report.qualification {
            if !qual.safe_to_recommend {
                return Ok(ExitCode::from(1));
            }
        } else if report.summary.accidental_divergences > 0 {
            return Ok(ExitCode::from(1));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn print_align(report: &AlignReport) {
    if report.is_clean() {
        println!("component locks already match the root");
    } else {
        for line in &report.changed {
            println!("{line}");
        }
    }
}

fn resolve_root(root: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = root {
        path.canonicalize()
            .with_context(|| format!("resolve root {}", path.display()))
    } else {
        let output = std::process::Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .context("run git rev-parse --show-toplevel")?;
        if !output.status.success() {
            anyhow::bail!(
                "not inside a git checkout: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(PathBuf::from(
            String::from_utf8_lossy(&output.stdout).trim(),
        ))
    }
}

fn print_bump(report: &BumpReport) {
    let action = if report.plan { "plan" } else { "bump" };
    println!(
        "{action}: {} {} -> {}",
        report.input, report.root.old, report.root.new
    );
    for component in &report.components {
        let branch = component
            .branch
            .as_deref()
            .map(|branch| format!(" branch {branch}"))
            .unwrap_or_default();
        match (&component.commit, &component.change) {
            (Some(commit), _) => println!("  {:<12} {commit}{branch}", component.name),
            (None, Some(change)) => println!("  {:<12} {change}", component.name),
            (None, None) => println!("  {}", component.name),
        }
        if let Some(url) = &component.pr_url {
            println!("  {:<12} {url}", "");
        }
    }
    if report.plan {
        if let Some(files) = &report.superproject.files {
            println!("superproject files: {}", files.join(" "));
        }
    } else if let Some(commit) = &report.superproject.commit {
        let branch = report
            .superproject
            .branch
            .as_deref()
            .map(|branch| format!(" branch {branch}"))
            .unwrap_or_default();
        println!("superproject {commit}{branch}");
        if let Some(url) = &report.superproject.pr_url {
            println!("superproject pr {url}");
        }
    }
}
