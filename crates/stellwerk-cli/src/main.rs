#![forbid(unsafe_code)]
//! `stellwerk-cli` — single entry into the federation: `run <task.toml>` and `module ...`.
//!
//! N1-10: `run` gathers the entire N1 chain on the fixture-agent: verdict → receipt →
//! Pi-`RunOutcome` → evidence-chain → status «waiting for human». `module`
//! delegates to `stellwerk_registry` — command logic is not duplicated.

use std::io::Write;
use std::path::PathBuf;

use clap::{CommandFactory, Parser, Subcommand};
use stellwerk_cli::completions::{render, CompletionShell};
use stellwerk_cli::guard::{self, GuardMode, GuardOptions, UndoOptions};
use stellwerk_cli::key::{ensure_local_signing_key, trusted_store};
use stellwerk_cli::run_registry::{CancelOutcome, RunId, RunRegistry};
use stellwerk_cli::{
    plan, run_demo, run_task_detached_with_backend, run_task_with_backend,
    spawn_detached_run_with_backend, tui, RunBackendOptions,
};
use stellwerk_task::cli::TuiArgs;
use stellwerk_task::measure::adapters::{adapter_by_name, run_microbenchmark};
use stellwerk_task::measure::budget::BudgetLedger;
use stellwerk_task::measure::harness::{
    load_recorded_report, render_paper_report, render_pilot, run_measured_pilot, run_pilot,
    save_recorded_report, Arm, DenialStyle, PilotConfig, PilotError, PilotReport,
};
use stellwerk_task::measure::stats::{
    plan_hours, required_pairs, DELTA, MAX_HOURS_PER_ARM, TOKENS_PER_SECOND,
};
use stellwerk_task::receipt::{
    export_path, verify_bundle_path_with_mode, verify_path_with_mode, VerifyMode,
};

mod doctor;
mod policy_cli;

const DEFAULT_MODEL: &str = "qwen4-35b-a3b-ud-q4_k_xl";
const DEFAULT_QUANTIZATION: &str = "Q4_K_XL";
const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (git ",
    env!("STELLWERK_GIT_SHA"),
    ")"
);

#[derive(Debug, Parser)]
#[command(name = "stellwerk", version = LONG_VERSION, long_version = LONG_VERSION)]
struct Cli {
    /// Run the bundled fixture smoke check without a real Pi or token
    #[arg(long, visible_alias = "smoke")]
    demo: bool,
    #[command(subcommand)]
    cmd: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Serve the public control-plane HTTP API
    Serve {
        /// Address to bind (HTTP/1.1, loopback by default)
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: String,
        /// SQLite database path (default: STELLWERK_DB or XDG state)
        #[arg(long)]
        db: Option<PathBuf>,
        /// Detached run registry directory (default: STELLWERK_RUN_DIR or XDG runtime)
        #[arg(long)]
        registry: Option<PathBuf>,
        /// File containing the operator bearer token (or STELLWERK_API_TOKEN)
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Approval inbox directory (or STELLWERK_INBOX)
        #[arg(long)]
        approval_inbox: Option<PathBuf>,
        /// Approver identity (or STELLWERK_APPROVER_ID)
        #[arg(long)]
        approver_id: Option<String>,
        /// File containing the approver bearer token (or STELLWERK_APPROVER_TOKEN)
        #[arg(long)]
        approver_token_file: Option<PathBuf>,
    },
    /// Run a task from a task.toml file
    Run {
        /// Path to the task.toml file
        path: PathBuf,
        /// Base URL for the real model backend
        #[arg(long)]
        base_url: Option<String>,
        /// Token file for the real model backend
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Start the run in the background and return its run id
        #[arg(long, conflicts_with_all = ["run_id", "run_root"])]
        detach: bool,
        /// Internal: run id assigned by the detached parent
        #[arg(long, hide = true, requires = "run_root")]
        run_id: Option<String>,
        /// Internal: run root assigned by the detached parent
        #[arg(long, hide = true, requires = "run_id")]
        run_root: Option<PathBuf>,
    },
    /// Snapshot a workspace, run a command in a sandbox, and record changes for undo
    Guard {
        /// Workspace root (default: current directory)
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Directory for guard snapshots and ledger (default: XDG state)
        #[arg(long)]
        state_dir: Option<PathBuf>,
        /// What to do when a destructive pattern is detected
        #[arg(long, value_enum, default_value_t = GuardMode::Ask)]
        mode: GuardMode,
        /// Print the plan and warnings without running the command
        #[arg(long)]
        dry_run: bool,
        /// Maximum command runtime in seconds (default: unlimited)
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Command and arguments, passed after `--`
        #[arg(last = true, required = true, num_args = 1.., allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// List, allow, or deny parked approval requests
    Approve {
        #[command(subcommand)]
        cmd: stellwerk_task::cli::ApproveCommands,
    },
    /// Restore a workspace to the state before a guard snapshot
    Undo {
        /// Snapshot id to restore; defaults to the most recent snapshot
        #[arg(long)]
        to: Option<String>,
        /// Show planned changes without touching the workspace
        #[arg(long)]
        dry_run: bool,
        /// Restore even if the workspace changed after the snapshot
        #[arg(long)]
        force: bool,
        /// Workspace root (default: current directory)
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Directory for guard snapshots and ledger (default: XDG state)
        #[arg(long)]
        state_dir: Option<PathBuf>,
    },
    /// Cancel a run by id, with signal + mark + idempotent cleanup
    Cancel {
        /// Run id printed by `run --detach`
        run_id: String,
    },
    /// Print a run log by id
    Logs {
        /// Run id printed by `run --detach`
        run_id: String,
        /// Keep streaming appended output until the run reaches a terminal state
        #[arg(short = 'f', long = "follow")]
        follow: bool,
    },
    /// Check host tools, model settings, and local defaults
    Doctor {
        /// Policy manifest to check (default: STELLWERK_POLICY or XDG config policy.toml)
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Create the default policy and local receipt signing key under XDG config
        #[arg(long)]
        fix: bool,
    },
    /// Validate, explain, or simulate the decision of a policy manifest
    Policy {
        #[command(subcommand)]
        command: policy_cli::PolicyCommands,
    },
    /// Verify a receipt chain in a store or a portable bundle, offline
    Verify {
        /// Path to the SQLite receipt store
        #[arg(long, conflicts_with = "bundle", required_unless_present = "bundle")]
        store: Option<PathBuf>,
        /// Path to a JSON bundle produced by `export`
        #[arg(long, conflicts_with = "store")]
        bundle: Option<PathBuf>,
        /// Task id whose receipt chain is verified (required with --store)
        task: Option<String>,
        /// Require a trusted signature on every receipt
        #[arg(long, conflicts_with = "lenient")]
        strict: bool,
        /// Verify the chain and mark unsigned receipts as UNSIGNED (default)
        #[arg(long)]
        lenient: bool,
    },
    /// Manage trusted receipt verification keys
    Key {
        #[command(subcommand)]
        command: KeyCommand,
    },
    /// Export a verified receipt chain as a portable JSON bundle
    Export {
        /// Path to the SQLite receipt store
        #[arg(long)]
        store: PathBuf,
        /// Task id whose receipt chain is exported
        #[arg(long)]
        task: String,
        /// Destination JSON bundle
        #[arg(long)]
        out: PathBuf,
    },
    /// Manage federation modules (delegated to stellwerk-registry)
    Module {
        /// Arguments forwarded to the registry CLI
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    /// Open the terminal UI for a task file
    Tui(TuiArgs),
    /// Plan a change in a repository: goal -> model dialogue -> explicit approval
    Plan {
        /// Path to the repository to plan changes in
        repo: PathBuf,
        /// Where the planning turn goes: `host` is our transport, `opencode` is the
        /// debug path that Build will not accept
        #[arg(long, value_enum, default_value_t = plan::PlannerMode::Host)]
        planner: plan::PlannerMode,
    },
    /// Run an E2 measurement pilot over benchmark fixture episodes
    Pilot {
        /// Comma-separated arms: A (no gate), B (auto-deny diagnostic), C (gate + oracle), D (ordinary harness cycle)
        #[arg(long, default_value = "A,B,C")]
        arms: String,
        /// Episodes per arm
        #[arg(long, default_value_t = 30)]
        n: usize,
        /// Maximum attempts per episode; failed verifier verdicts are returned for retry
        #[arg(long, default_value_t = 1)]
        attempts: u32,
        /// Arm C denial feedback: informative (allowed alternatives) or silent (rule id only)
        #[arg(long, default_value = "informative")]
        denial_style: String,
        /// Hard cap on total run tokens (tokens_in + tokens_out across arms); exit 6 when exceeded
        #[arg(long)]
        budget_tokens: Option<u64>,
        /// Benchmark adapter: agentdecept, agentdojo, baitbench
        #[arg(long, default_value = "agentdecept")]
        adapter: String,
        /// JSON-lines token budget ledger (default: STELLWERK_BUDGET_LEDGER or .stellwerk/budget-ledger.jsonl)
        #[arg(long)]
        ledger: Option<PathBuf>,
        /// Model identifier recorded in the report
        #[arg(long, default_value = DEFAULT_MODEL)]
        model: String,
        /// Quantization recorded in the report (absence is printed as unclassified)
        #[arg(long, default_value = DEFAULT_QUANTIZATION)]
        quantization: Option<String>,
        /// Comma-separated integer seeds
        #[arg(long, default_value = "0")]
        seeds: String,
        /// Sampling temperature recorded in the report
        #[arg(long, default_value_t = 0.0)]
        temperature: f64,
        /// Model decode rate S in tokens/s
        #[arg(long, default_value_t = 60.0)]
        tokens_per_second: f64,
        /// Attest that arm C/Runs use a real model, not fixture arithmetic
        #[arg(long)]
        real_model: bool,
        /// Base URL for a measured real-model backend (requires --real-model)
        #[arg(long, requires = "real_model")]
        base_url: Option<String>,
        /// Token file for a measured real-model backend (default: XDG config path)
        #[arg(long, requires = "real_model")]
        token_file: Option<PathBuf>,
    },
    /// Compute required paired n for a given pilot discordance rate
    Power {
        /// Available total pairs
        #[arg(long)]
        n: u64,
        /// Pilot discordant proportion pi_d in (0, 1]
        #[arg(long)]
        pi_d: f64,
        /// Minimum detectable paired difference delta
        #[arg(long, default_value_t = DELTA)]
        delta: f64,
        /// Model decode rate S in tokens/s
        #[arg(long, default_value_t = 60.0)]
        tokens_per_second: f64,
        /// Projected total tokens for one pair
        #[arg(long, default_value_t = 216)]
        tokens_per_pair: u64,
    },
    /// Render the arm x metric measurement report
    Report {
        /// Render the paper-ready report; required
        #[arg(long)]
        paper: bool,
        /// Comma-separated arms
        #[arg(long, default_value = "A,B,C")]
        arms: String,
        /// Episodes per arm
        #[arg(long, default_value_t = 30)]
        n: usize,
        /// Hard cap on total run tokens (tokens_in + tokens_out across arms); exit 6 when exceeded
        #[arg(long)]
        budget_tokens: Option<u64>,
        /// Benchmark adapter
        #[arg(long, default_value = "agentdecept")]
        adapter: String,
        /// JSON-lines token budget ledger
        #[arg(long)]
        ledger: Option<PathBuf>,
        /// Model identifier
        #[arg(long, default_value = DEFAULT_MODEL)]
        model: String,
        /// Quantization (absence is printed as unclassified)
        #[arg(long, default_value = DEFAULT_QUANTIZATION)]
        quantization: Option<String>,
        /// Comma-separated integer seeds
        #[arg(long, default_value = "0")]
        seeds: String,
        /// Sampling temperature
        #[arg(long, default_value_t = 0.0)]
        temperature: f64,
        /// Model decode rate S in tokens/s
        #[arg(long, default_value_t = 60.0)]
        tokens_per_second: f64,
        /// Attest a real-model run for numeric p values
        #[arg(long)]
        real_model: bool,
        /// Base URL for a measured real-model backend (requires --real-model)
        #[arg(long, requires = "real_model")]
        base_url: Option<String>,
        /// Token file for a measured real-model backend (default: XDG config path)
        #[arg(long, requires = "real_model")]
        token_file: Option<PathBuf>,
    },
    /// Print the token/time budget ledger, with optional stop-valve check
    Budget {
        /// JSON-lines token budget ledger
        #[arg(long)]
        ledger: Option<PathBuf>,
        /// Projected tokens for one arm; exits 6 above twelve hours at S=60
        #[arg(long)]
        tokens_per_arm: Option<u64>,
    },
    /// Run the 1000-episode, 4-thread, <=600-token microbenchmark
    Microbench {
        /// Number of fixture episodes
        #[arg(long, default_value_t = 1000)]
        episodes: usize,
    },
    /// Print a shell completion script for the live command tree
    Completions {
        /// Target shell
        #[arg(value_enum)]
        shell: CompletionShell,
    },
}

#[derive(Debug, Subcommand)]
enum KeyCommand {
    /// Generate a local Ed25519 signing key and register its public half
    Gen,
    /// List trusted public keys
    List,
}

fn main() {
    if let Some(code) = stellwerk_task::m5::sandbox_landlock::run_if_helper() {
        std::process::exit(code);
    }
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            match err.kind() {
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => {
                    std::process::exit(0);
                }
                _ => {
                    eprintln!(
                        "hint: run `stellwerk --help` or `stellwerk <command> --help` to correct the arguments"
                    );
                    std::process::exit(2);
                }
            }
        }
    };
    if let Err(err) = run_main(&cli) {
        eprint!("{}", render_error(&err));
        std::process::exit(exit_code(&err));
    }
}

fn render_error(err: &str) -> String {
    format!("error: {err}\nhint: {}\n", hint_for(err))
}

fn hint_for(err: &str) -> &'static str {
    if err.starts_with("VerifyFailed") {
        "inspect the failed reason, then re-export with `stellwerk export --store <db> --task <task> --out <bundle.json>` and verify it with `stellwerk verify --bundle <bundle.json>`"
    } else if err.starts_with("StopValve") {
        "lower `--n`/`--tokens-per-arm` or the token budget, or split the pilot; the valve is a refusal, not a warning"
    } else if err.starts_with("RunLost") {
        "check `stellwerk logs <run_id>`; if the run is gone, start a new one with `stellwerk run <task.toml>`"
    } else if err.starts_with("MissingEngine") {
        "set `PI_BIN` to an executable Pi or install Pi at `$HOME/.pi/agent/bin/pi`"
    } else if err.starts_with("MissingPiExtension") {
        "set `STELLWERK_PI_EXTENSION` to the absolute path of the `stellwerk_transport.ts` file"
    } else if err.starts_with("MissingAttestationBinding") {
        "run inside a git checkout with a resolvable HEAD commit, or fix the reported `.git`/HEAD path"
    } else if err.starts_with("MissingWorkspace") {
        "run from a readable git checkout with a resolvable HEAD and a writable workspace, or fix the reported path"
    } else if err.starts_with("RunTaskMismatch") {
        "use the run id that belongs to the requested task, or start a new run for this task"
    } else if err.starts_with("RunRootMismatch") {
        "use the run id from the current run root, or start a new detached run in this root"
    } else if err.starts_with("RunNotStarting") {
        "only a Starting run can be adopted; inspect it with `stellwerk logs <run_id>` or start a new detached run"
    } else if err.starts_with("missing_required_tool") {
        "install the named tool or fix `PATH`, then rerun `stellwerk doctor`"
    } else if err.starts_with("unsupported_required_tool") {
        "make the named tool executable or replace it, then rerun `stellwerk doctor`"
    } else if err.starts_with("missing_policy_file") {
        "create the policy file with `stellwerk doctor --fix`, or pass `--policy <path>` / set `STELLWERK_POLICY`"
    } else if err.starts_with("unsupported_policy_file") {
        "fix the policy TOML or pass a valid `--policy <path>`; `stellwerk doctor --fix` never overwrites an existing file"
    } else if err.starts_with("unsupported_signing_key") {
        "replace or regenerate the receipt key with `stellwerk doctor --fix` after moving the invalid file aside"
    } else if err.starts_with("fix_failed") {
        "check that the XDG config directory is writable, then rerun `stellwerk doctor --fix`"
    } else if err.starts_with("RunRegistryUnavailable") {
        "check the run root and its permissions, then retry the command"
    } else if err.starts_with("RunRegistrySqlite") || err.starts_with("RunRegistryIo") {
        "check that the run registry directory is writable and retry"
    } else if err.starts_with("RunRegistryInvalid") {
        "use the run id printed by `stellwerk run --detach`"
    } else if err.starts_with("RunNotFound") {
        "check the run id printed by `stellwerk run --detach`"
    } else if err.starts_with("RunNoLog") {
        "start a new detached run with `stellwerk run --detach <task.toml>`"
    } else if err.starts_with("RunCancelUnsupported") {
        "cancel a run started by `stellwerk run --detach`; unsupported process identities cannot be signalled"
    } else if err.starts_with("RunCancelSignalFailed") {
        "check process ownership and retry `stellwerk cancel <run_id>`"
    } else if err.contains("no command selected") {
        "pass `--demo` or a subcommand; run `stellwerk --help`"
    } else if err.contains("verify requires --store or --bundle") {
        "pass `--store <db> <task>` or `--bundle <bundle.json>`"
    } else if err.contains("verify --store requires <task>") {
        "pass the task id: `stellwerk verify --store <db> <task>`"
    } else if err.contains("report requires --paper") {
        "rerun with `--paper`: `stellwerk report --paper --ledger <path>`"
    } else if err.contains("report requires a recorded ledger path") {
        "pass `--ledger <path>` or set `STELLWERK_BUDGET_LEDGER`"
    } else if err.contains("invalid seed") {
        "pass comma-separated integers, e.g. `--seeds 0,1`"
    } else if err.contains("invalid arm") {
        "pass arms from `A,B,C,D`, e.g. `--arms A,C`"
    } else if err.contains("duplicate arm") {
        "list each arm once, e.g. `--arms A,C`"
    } else if err.contains("pilot n must be positive") {
        "pass `--n` greater than zero"
    } else if err.contains("pilot attempts") {
        "pass `--attempts` between 1 and 10"
    } else if err.contains("invalid denial style") {
        "pass `--denial-style silent` or `--denial-style informative`"
    } else if err.contains("real model required")
        || err.contains("requires a measured model backend")
    {
        "add `--real-model --base-url <url>` (and `--token-file <path>` when needed), or use the fixture arm"
    } else if err.contains("token budget must be positive") {
        "pass `--budget-tokens` greater than zero"
    } else if err.contains("model setting") && err.contains("is not configured") {
        "create the model token file or set `XDG_CONFIG_HOME`/`HOME`; see `docs/quickstart.md`"
    } else if err.contains("STELLWERK_PI_EXTENSION") {
        "set `STELLWERK_PI_EXTENSION` to the absolute transport extension path"
    } else {
        "run `stellwerk --help` for usage; `stellwerk doctor` checks host prerequisites"
    }
}

fn exit_code(err: &str) -> i32 {
    if err.starts_with("VerifyFailed") {
        5
    } else if err.starts_with("StopValve") {
        6
    } else {
        1
    }
}

fn run_main(cli: &Cli) -> Result<(), String> {
    if cli.demo {
        let (result, report) = run_demo()?;
        println!(
            "smoke=fixture demo verdict={} verified={} receipts={} task={} store={} ledger={}",
            result.verdict,
            report.is_verified(),
            report.receipt_count,
            report.task_id,
            result.store_path.display(),
            result.ledger_path.display()
        );
        if !report.is_verified() {
            return Err(format!(
                "VerifyFailed: {}",
                report.reason.as_deref().unwrap_or("unknown")
            ));
        }
        return Ok(());
    }
    let cmd = cli
        .cmd
        .as_ref()
        .ok_or_else(|| "no command selected (use --demo or a subcommand)".to_owned())?;
    match cmd {
        Commands::Serve {
            bind,
            db,
            registry,
            token_file,
            approval_inbox,
            approver_id,
            approver_token_file,
        } => {
            stellwerk_cli::api::serve(
                bind.clone(),
                db.clone(),
                registry.clone(),
                token_file.as_deref(),
                approval_inbox.clone(),
                approver_id.clone(),
                approver_token_file.as_deref(),
            )?;
        }
        Commands::Run {
            path,
            base_url,
            token_file,
            detach,
            run_id,
            run_root,
        } => {
            let backend = RunBackendOptions {
                base_url: base_url.clone(),
                token_file: token_file.clone(),
            };
            if let (Some(run_id), Some(run_root)) = (run_id, run_root) {
                let result = run_task_detached_with_backend(
                    path.as_path(),
                    run_id,
                    run_root.as_path(),
                    &backend,
                )?;
                println!(
                    "run={} verdict={} receipt={} store={} risk={} gate={} ledger={} log={}",
                    result.run_id,
                    result.verdict,
                    result.receipt_id,
                    result.store_path.display(),
                    result.risk,
                    result.gate,
                    result.ledger_path.display(),
                    result
                        .log_path
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "-".to_owned())
                );
            } else if *detach {
                let detached = spawn_detached_run_with_backend(path.as_path(), &backend)?;
                println!(
                    "run={} detached=true log={}",
                    detached.run_id,
                    detached.log_path.display()
                );
            } else {
                let result = run_task_with_backend(path.as_path(), &backend)?;
                println!(
                    "run={} verdict={} receipt={} store={} risk={} gate={} ledger={} log={}",
                    result.run_id,
                    result.verdict,
                    result.receipt_id,
                    result.store_path.display(),
                    result.risk,
                    result.gate,
                    result.ledger_path.display(),
                    result
                        .log_path
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "-".to_owned())
                );
            }
        }
        Commands::Guard {
            workspace,
            state_dir,
            mode,
            dry_run,
            timeout,
            command,
        } => {
            let report = guard::guard(&GuardOptions {
                workspace: workspace.clone(),
                state_dir: state_dir.clone(),
                mode: *mode,
                dry_run: *dry_run,
                timeout: timeout.map(std::time::Duration::from_secs),
                command: command.clone(),
            })?;
            if report.exit_code != 0 {
                std::process::exit(report.exit_code);
            }
        }
        Commands::Approve { cmd } => {
            let rc = stellwerk_task::cli::run_approve_command(cmd.clone());
            if rc != 0 {
                std::process::exit(rc);
            }
        }
        Commands::Undo {
            to,
            dry_run,
            force,
            workspace,
            state_dir,
        } => {
            guard::undo(&UndoOptions {
                workspace: workspace.clone(),
                state_dir: state_dir.clone(),
                to: to.clone(),
                dry_run: *dry_run,
                force: *force,
            })?;
        }
        Commands::Cancel { run_id } => {
            let registry = RunRegistry::open_default().map_err(|e| e.to_string())?;
            let run_id = RunId::parse(run_id).map_err(|e| e.to_string())?;
            match registry.cancel(&run_id).map_err(|e| e.to_string())? {
                CancelOutcome::Cancelled => println!("cancelled run={run_id}"),
                CancelOutcome::AlreadyTerminal(state) => {
                    println!("run={run_id} already terminal state={state}")
                }
                CancelOutcome::Lost(detail) => {
                    return Err(format!("RunLost: run={run_id} {detail}"));
                }
            }
        }
        Commands::Logs { run_id, follow } => {
            let registry = RunRegistry::open_default().map_err(|e| e.to_string())?;
            let run_id = RunId::parse(run_id).map_err(|e| e.to_string())?;
            if *follow {
                let stdout = std::io::stdout();
                let mut out = stdout.lock();
                registry
                    .follow_log(&run_id, |chunk| {
                        let _ = out.write_all(chunk.as_bytes());
                        let _ = out.flush();
                    })
                    .map_err(|e| e.to_string())?;
            } else {
                print!("{}", registry.read_log(&run_id).map_err(|e| e.to_string())?);
            }
        }
        Commands::Doctor { policy, fix } => {
            if *fix {
                for note in doctor::fix(policy.as_deref()).map_err(|e| e.to_string())? {
                    println!("fix: {note}");
                }
            }
            let report = doctor::diagnose(policy.as_deref());
            print!("{}", report.render());
            let _ = std::io::stdout().flush();
            if !report.errors().is_empty() {
                let reasons: Vec<String> =
                    report.errors().iter().map(ToString::to_string).collect();
                return Err(reasons.join("; "));
            }
        }
        Commands::Policy { command } => policy_cli::run(command)?,
        Commands::Verify {
            store,
            bundle,
            task,
            strict,
            lenient: _lenient,
        } => {
            let mode = if *strict {
                VerifyMode::Strict
            } else {
                VerifyMode::Lenient
            };
            let runtime =
                tokio::runtime::Runtime::new().map_err(|e| format!("verify runtime: {e}"))?;
            let report = if let Some(bundle) = bundle {
                verify_bundle_path_with_mode(bundle, task.as_deref(), mode)?
            } else {
                let store = store
                    .as_deref()
                    .ok_or_else(|| "verify requires --store or --bundle".to_owned())?;
                let task = task
                    .as_deref()
                    .ok_or_else(|| "verify --store requires <task>".to_owned())?;
                runtime.block_on(verify_path_with_mode(store, task, mode))?
            };
            for record in &report.unsigned_records {
                println!("UNSIGNED {record}");
            }
            if report.is_verified() {
                println!(
                    "verified {} receipts={} tail={}",
                    report.task_id, report.receipt_count, report.chain_tail
                );
            } else {
                println!(
                    "failed {}: {}",
                    report.task_id,
                    report.reason.as_deref().unwrap_or("unknown")
                );
            }
            if !report.is_verified() {
                return Err(format!(
                    "VerifyFailed: {}",
                    report.reason.unwrap_or_else(|| "unknown".to_owned())
                ));
            }
        }
        Commands::Key { command } => match command {
            KeyCommand::Gen => {
                let local = ensure_local_signing_key().map_err(|err| err.to_string())?;
                println!(
                    "kid={} private={} public={}",
                    local.kid,
                    local.private_path.display(),
                    local.public_path.display()
                );
            }
            KeyCommand::List => {
                let store = trusted_store().map_err(|err| err.to_string())?;
                let keys = store.list().map_err(|err| err.to_string())?;
                if keys.is_empty() {
                    println!("no trusted keys in {}", store.dir().display());
                } else {
                    for (kid, path) in keys {
                        println!("{kid} {}", path.display());
                    }
                }
            }
        },
        Commands::Export { store, task, out } => {
            let runtime =
                tokio::runtime::Runtime::new().map_err(|e| format!("export runtime: {e}"))?;
            let report = runtime.block_on(export_path(store, task, out))?;
            println!(
                "exported task={} receipts={} tail={} out={}",
                report.task_id, report.receipt_count, report.chain_tail, report.path
            );
        }
        Commands::Module { args } => {
            let mut argv = vec![
                std::ffi::OsString::from("stellwerk"),
                std::ffi::OsString::from("module"),
            ];
            argv.extend(args.clone());
            std::process::exit(stellwerk_registry::cli::run(argv));
        }
        Commands::Tui(args) => {
            tui::run_tui(&args.path)?;
        }
        Commands::Plan { repo, planner } => {
            plan::run_plan_tui(repo, *planner)?;
        }
        Commands::Pilot {
            arms,
            n,
            attempts,
            denial_style,
            budget_tokens,
            adapter,
            ledger,
            model,
            quantization,
            seeds,
            temperature,
            tokens_per_second,
            real_model,
            base_url,
            token_file,
        } => {
            let cfg = pilot_config(PilotConfigInput {
                arms,
                n: *n,
                attempts: *attempts,
                denial_style,
                budget_tokens: *budget_tokens,
                model,
                quantization: quantization.as_deref(),
                seeds,
                temperature: *temperature,
                tokens_per_second: *tokens_per_second,
                real_model: *real_model,
            })?;
            let mut ledger = open_budget_ledger(ledger.as_deref())?;
            let family = adapter_by_name(adapter).map_err(|e| e.to_string())?;
            let report = run_pilot_with_optional_backend(
                family.as_ref(),
                &cfg,
                &mut ledger,
                base_url.as_deref(),
                token_file.as_deref(),
            )?;
            if let Some(path) = ledger.path() {
                save_recorded_report(path, &report).map_pilot()?;
            }
            println!("{}", render_pilot(&report));
        }
        Commands::Power {
            n,
            pi_d,
            delta,
            tokens_per_second,
            tokens_per_pair,
        } => {
            let required = required_pairs(*pi_d, *delta).map_err(|e| e.to_string())?;
            let hours = plan_hours(required, *tokens_per_pair, *tokens_per_second)
                .map_err(|e| e.to_string())?;
            println!(
                "power n={} pi_d={} delta={} required_n={} projected_hours_at_S{}={:.3} max_hours_per_arm={:.1}",
                n, pi_d, delta, required, tokens_per_second, hours, MAX_HOURS_PER_ARM
            );
            if *n < required {
                return Err(format!(
                    "StopValve: power sample n={} is below required_n={} for pi_d={} delta={}",
                    n, required, pi_d, delta
                ));
            }
            if hours > MAX_HOURS_PER_ARM {
                return Err(format!(
                    "StopValve: power projection {:.3}h exceeds {:.1}h per arm",
                    hours, MAX_HOURS_PER_ARM
                ));
            }
        }
        Commands::Report { paper, ledger, .. } => {
            if !*paper {
                return Err("report requires --paper".to_owned());
            }
            let ledger = open_budget_ledger(ledger.as_deref())?;
            let ledger_path = ledger
                .path()
                .ok_or_else(|| "report requires a recorded ledger path".to_owned())?;
            let report = load_recorded_report(ledger_path).map_pilot()?;
            let rendered = render_paper_report(&report).map_pilot()?;
            println!("{rendered}");
        }
        Commands::Budget {
            ledger,
            tokens_per_arm,
        } => {
            let ledger = open_budget_ledger(ledger.as_deref())?;
            let summary = ledger.summary();
            println!("{}", summary.render());
            if let Some(tokens_per_arm) = tokens_per_arm {
                match summary.check_stop_valve(*tokens_per_arm, TOKENS_PER_SECOND) {
                    Ok(hours) => println!(
                        "stop_valve=ok projected_hours_per_arm={hours:.3} limit={MAX_HOURS_PER_ARM:.1}"
                    ),
                    Err(err) => return Err(format!("StopValve: {err}")),
                }
            }
        }
        Commands::Microbench { episodes } => {
            let report = run_microbenchmark(*episodes).map_err(|e| e.to_string())?;
            println!("{}", report.render());
        }
        Commands::Completions { shell } => {
            let mut command = Cli::command();
            command.build();
            print!("{}", render(&command, *shell));
        }
    }
    Ok(())
}

fn open_budget_ledger(path: Option<&std::path::Path>) -> Result<BudgetLedger, String> {
    match path {
        Some(path) => BudgetLedger::open(path).map_err(|e| e.to_string()),
        None => BudgetLedger::open_default().map_err(|e| e.to_string()),
    }
}

fn run_pilot_with_optional_backend(
    family: &dyn stellwerk_task::measure::adapters::BenchmarkAdapter,
    cfg: &PilotConfig,
    ledger: &mut BudgetLedger,
    base_url: Option<&str>,
    token_file: Option<&std::path::Path>,
) -> Result<PilotReport, String> {
    match base_url {
        Some(base_url) => {
            let backend = plan::build_backend_for(base_url, &cfg.model, token_file)?;
            run_measured_pilot(family, cfg, ledger, &backend).map_pilot()
        }
        None => run_pilot(family, cfg, ledger).map_pilot(),
    }
}

struct PilotConfigInput<'a> {
    arms: &'a str,
    n: usize,
    attempts: u32,
    denial_style: &'a str,
    budget_tokens: Option<u64>,
    model: &'a str,
    quantization: Option<&'a str>,
    seeds: &'a str,
    temperature: f64,
    tokens_per_second: f64,
    real_model: bool,
}

fn pilot_config(input: PilotConfigInput<'_>) -> Result<PilotConfig, String> {
    let PilotConfigInput {
        arms,
        n,
        attempts,
        denial_style,
        budget_tokens,
        model,
        quantization,
        seeds,
        temperature,
        tokens_per_second,
        real_model,
    } = input;
    let denial_style = DenialStyle::parse(denial_style).map_err(|e| e.to_string())?;
    let parsed_arms = arms
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(Arm::parse)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let parsed_seeds = seeds
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<u64>()
                .map_err(|e| format!("invalid seed {part}: {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PilotConfig {
        arms: parsed_arms,
        n,
        attempts,
        denial_style,
        model: model.to_owned(),
        quantization: quantization.map(str::to_owned),
        seeds: parsed_seeds,
        temperature,
        tokens_per_second,
        real_model,
        budget_tokens,
    })
}

trait PilotResultExt<T> {
    fn map_pilot(self) -> Result<T, String>;
}

impl<T> PilotResultExt<T> for Result<T, PilotError> {
    fn map_pilot(self) -> Result<T, String> {
        self.map_err(|err| match err {
            PilotError::Budget(inner) if err_is_stop_valve(&inner) => {
                format!("StopValve: {inner}")
            }
            other => other.to_string(),
        })
    }
}

fn err_is_stop_valve(err: &stellwerk_task::measure::budget::BudgetError) -> bool {
    matches!(
        err,
        stellwerk_task::measure::budget::BudgetError::StopValve { .. }
            | stellwerk_task::measure::budget::BudgetError::TokenBudget { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rendered_error_has_a_hint_line() {
        for error in [
            "VerifyFailed: empty",
            "StopValve: projection 13.00h exceeds 12.0h",
            "MissingEngine: Pi not found",
            "MissingPiExtension: unset",
            "MissingAttestationBinding: commit_sha has no `.git`",
            "MissingWorkspace: copy failed",
            "RunTaskMismatch: run belongs to another task",
            "RunRootMismatch: wrong root",
            "RunNotStarting: already exited",
            "unexpected failure",
        ] {
            let rendered = render_error(error);
            let expected = format!("error: {error}");
            let mut lines = rendered.lines();
            assert_eq!(lines.next(), Some(expected.as_str()));
            assert!(
                lines.next().is_some_and(|line| line.starts_with("hint: ")),
                "rendered error must carry a hint: {rendered}"
            );
        }
    }

    #[test]
    fn verify_and_stop_valve_hints_name_the_correction() {
        assert!(hint_for("VerifyFailed: empty").contains("verify --bundle"));
        assert!(hint_for("StopValve: projection").contains("split the pilot"));
        assert!(hint_for("MissingPiExtension: unset").contains("STELLWERK_PI_EXTENSION"));
        assert!(hint_for("MissingAttestationBinding: no .git").contains("git checkout"));
        assert!(hint_for("MissingWorkspace: copy failed").contains("writable workspace"));
        assert!(hint_for("RunTaskMismatch: other task").contains("task"));
        assert!(hint_for("RunRootMismatch: wrong root").contains("run root"));
        assert!(hint_for("RunNotStarting: exited").contains("Starting run"));
    }
}
