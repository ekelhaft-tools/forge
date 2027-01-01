#![forbid(unsafe_code)]

mod constitution;
mod context;
mod draft;
mod events;
mod evidence;
mod git;
mod graph;
mod inbox;
mod install;
mod integration;
mod legacy;
mod migrate;
mod model;
mod operations;
mod placement;
mod plugins;
mod review;
mod secrets;
mod session;
mod update;
mod usage;
mod workflow;

use clap::{CommandFactory, Parser, Subcommand};
use std::{ffi::OsString, path::PathBuf};

type Result<T> = std::result::Result<T, String>;

#[derive(Parser)]
#[command(
    version,
    about = concat!("FORGE ", env!("CARGO_PKG_VERSION"), " — ", env!("CARGO_PKG_DESCRIPTION")),
    after_help = option_env!("FORGE_RELEASE_SOURCE")
)]
struct Cli {
    /// Run in this Git checkout.
    #[arg(short = 'C', global = true, default_value = ".")]
    directory: PathBuf,
    /// Emit one machine-readable object.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check a local release guide and optionally a downloaded executable.
    Update {
        #[command(subcommand)]
        action: update::Command,
    },
    /// Summarize committed task graphs and event history, locally.
    Analytics {
        session: Option<String>,
        #[arg(long)]
        recursive: bool,
        /// Local TOML price list per model and token kind (per million tokens).
        #[arg(long)]
        prices: Option<PathBuf>,
    },
    /// Show committed native session trees and their subtree identities.
    Tree {
        session: Option<String>,
        #[arg(long,default_value_t=32,value_parser=clap::value_parser!(u8).range(0..=32))]
        depth: u8,
        /// Omit a previously seen subtree by its full hash (repeatable).
        #[arg(long)]
        known: Vec<String>,
        #[arg(long)]
        since: Option<String>,
    },
    /// Create a root or a delegated draft.
    Session {
        #[command(subcommand)]
        action: graph::SessionCommand,
    },
    /// Inspect repository identity, worktree namespace and dispatcher health.
    Doctor { session: Option<String> },
    /// Execute an approved, committed plan up to the next handoff. Preview by default.
    Execute(operations::Execute),
    /// Preview or run selected code fences in a committed session checks.md.
    Checks(operations::Checks),
    /// Show the next actions, blockers, scope and required checks.
    Next {
        session: Option<String>,
        #[arg(long, conflicts_with = "task")]
        recursive: bool,
        #[arg(long)]
        task: Option<String>,
        #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(1..=64))]
        limit: u8,
    },
    /// Prepare a focused implementer or reviewer handoff.
    Handoff {
        session: String,
        task: String,
        #[arg(long, value_enum)]
        role: Option<operations::Role>,
    },
    /// Compare recorded claims and submissions with Git and worktree state.
    Reconcile { session: Option<String> },
    /// Render a PR-ready local summary of revisions, checks and missing evidence.
    Report { session: Option<String> },
    /// Inspect pinned external session prerequisites.
    Gate { session: Option<String> },
    /// Preview disjoint claims and managed checkouts. Writes only with --apply.
    Dispatch {
        #[arg(required_unless_present = "recursive")]
        session: Option<String>,
        #[arg(long, conflicts_with = "task")]
        recursive: bool,
        #[arg(long, required_if_eq("apply", "true"))]
        by: Option<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
        limit: Option<u16>,
        #[arg(long)]
        apply: bool,
    },
    /// Check a reviewed merge, or explicitly integrate a pinned task revision.
    Integrate {
        session: String,
        task: String,
        #[arg(long, required_if_eq("apply", "true"))]
        revision: Option<String>,
        #[arg(long)]
        apply: bool,
    },
    /// Suspend a published session while retaining ownership.
    Pause(Control),
    /// Resume a paused session.
    Resume(Control),
    /// End a published session without deleting its work.
    Abort(Control),
    /// Return an abandoned, unsubmitted claim to pending without deleting work.
    Release {
        #[command(flatten)]
        control: Control,
        task: String,
    },
    /// Move completed managed task worktrees into archived/ (preview by default).
    Retire {
        session: String,
        #[arg(long)]
        apply: bool,
    },
    /// Preview a legacy handoff, or write a fresh native draft with --apply.
    Migrate(migrate::Options),
    /// Install adapters or request a migration from the calling harness.
    Install(install::Options),
    /// Enumerate committed local session refs, or inspect a named session.
    Status { session: Option<String> },
    /// Show the articles of .forge/constitution.md committed at HEAD. Read-only.
    Constitution,
    /// Forecast overlapping owned paths of open sessions and waiting work, and
    /// probe branches not yet integrated. Read-only.
    Overlaps {
        session: Option<String>,
        #[arg(long, requires = "session")]
        task: Option<String>,
        /// Integration target (default: origin/HEAD, else origin/main, origin/master, main, master).
        #[arg(long, value_name = "REF")]
        into: Option<String>,
    },
    /// List what waits on a person across your repositories. Read-only.
    Inbox {
        /// Also inspect this repository (repeatable).
        #[arg(long = "repo", value_name = "PATH")]
        repos: Vec<PathBuf>,
        /// Skip FORGE namespace discovery; inspect only -C and --repo.
        #[arg(long)]
        only: bool,
    },
    /// Give an agent a compact handoff; infer the session from the branch.
    Context {
        session: Option<String>,
        #[arg(long, conflicts_with = "task")]
        recursive: bool,
        /// Omit a previously seen subtree by its full hash (repeatable).
        #[arg(long, requires = "recursive")]
        known: Vec<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(1..=64))]
        limit: u8,
        /// Return only "unchanged" if the previous JSON cursor still matches.
        #[arg(long)]
        since: Option<String>,
    },
    /// Classify every registered checkout by branch and session.
    Worktrees,
    /// Create a starter plan on forge/<session>/session.
    Init { session: String },
    /// List, read or edit session Markdown artifacts.
    #[command(visible_alias = "md")]
    Artifact {
        #[command(subcommand)]
        action: workflow::artifacts::Command,
    },
    /// Record the harness's alternatives in brainstorm.md without overwriting work.
    Brainstorm(workflow::Artifact),
    /// Record research.md for the human-selected direction.
    Research(workflow::Artifact),
    /// Check a plan. --apply records a Markdown verdict on the dispatcher.
    Validate {
        session: String,
        #[arg(long)]
        apply: bool,
        /// Explicitly replace the specified prior validation digest.
        #[arg(long, requires = "apply")]
        replace: Option<String>,
    },
    /// Publish with `plan SESSION`, or inspect and edit native drafts.
    #[command(args_conflicts_with_subcommands = true, arg_required_else_help = true)]
    Plan {
        session: Option<String>,
        /// Record the architect's plan.md after research.
        #[arg(long, requires = "session")]
        file: Option<PathBuf>,
        #[arg(long, requires = "file")]
        apply: bool,
        #[command(subcommand)]
        action: Option<draft::PlanCommand>,
    },
    /// Inspect tasks or preview changes to a native draft.
    Task {
        #[command(subcommand)]
        action: draft::TaskCommand,
    },
    /// Approve exactly the displayed plan digest.
    Approve {
        session: String,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        by: String,
        /// Original full Git baseline for the Markdown session.
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        ack_warnings: bool,
        /// Use mode B: all tasks on the dedicated session branch.
        #[arg(long)]
        single_branch: bool,
        /// Evidence that a plan's explicit entry gate has been satisfied.
        #[arg(long)]
        gate_receipt: Option<String>,
    },
    /// Show claimable tasks and reasons for waiting.
    Ready { session: String },
    /// Claim a ready task and bind its base commit.
    Claim {
        session: String,
        task: String,
        #[arg(long)]
        by: String,
    },
    /// Create a managed task checkout, optionally at a new absolute path.
    Worktree {
        session: String,
        task: String,
        path: Option<PathBuf>,
        /// Recover a registered claim whose surviving branch has no checkout.
        #[arg(long)]
        reattach: bool,
    },
    /// Audit the cumulative session diff, or inspect a single task branch.
    Diff {
        session: String,
        task: Option<String>,
    },
    /// Submit the exact task branch head, checking its changed paths.
    Submit {
        session: String,
        task: String,
        #[arg(long)]
        by: String,
        /// Model family of the implementer; must agree with .forge/review.toml.
        #[arg(long)]
        family: Option<String>,
    },
    /// Accept a specific submission or return it for changes.
    Review {
        session: String,
        task: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        revision: String,
        #[arg(value_enum)]
        decision: events::Decision,
        #[arg(long)]
        note: String,
        /// Model family of the reviewer; must agree with .forge/review.toml.
        #[arg(long)]
        family: Option<String>,
    },
    /// Reference an external check against a specific submission.
    Verify {
        session: String,
        task: String,
        #[arg(long)]
        revision: String,
        #[arg(long)]
        check: String,
        #[arg(value_enum)]
        outcome: events::Outcome,
        #[arg(
            long,
            required_unless_present = "receipt_file",
            conflicts_with = "receipt_file"
        )]
        receipt: Option<String>,
        /// JSON with revision, check, outcome and a receipt reference. A
        /// relative path starts at the root of the checkout.
        #[arg(long)]
        receipt_file: Option<PathBuf>,
    },
    /// Confirm the reviewed and verified change was integrated.
    Complete { session: String, task: String },
    /// Close a finished session, retaining branches and checkouts.
    Archive { session: String },
    /// Show plugin commands on PATH and the context providers registered in
    /// ~/.forge/plugins.toml. Read-only, except that --check records status.
    #[command(args_conflicts_with_subcommands = true)]
    Plugins {
        /// Call each provider in scope with a check request.
        #[arg(long)]
        check: bool,
        #[command(subcommand)]
        action: Option<plugins::Action>,
    },
    /// Show and edit the private deny list, and scan for secrets. Output
    /// never repeats a name or a secret.
    Secrets {
        #[command(subcommand)]
        action: Option<secrets::Action>,
    },
    /// `forge NAME ARGS…` runs `forge-NAME` from PATH when no built-in
    /// command is named NAME.
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(clap::Args)]
struct Control {
    session: String,
    #[arg(long)]
    by: String,
    #[arg(long)]
    reason: String,
}

/// Print a usage error like clap does, except for `forge secrets`: the error
/// quotes the arguments, and someone may have typed a private name there.
fn usage(error: &clap::Error) -> std::process::ExitCode {
    let matches = Cli::command().ignore_errors(true).try_get_matches().ok();
    let secrets = matches
        .as_ref()
        .and_then(|m| m.subcommand_matches("secrets"));
    // The parser handles `forge help secrets …` itself.
    let args: Vec<_> = std::env::args_os().collect();
    let help = args.windows(2).any(|w| w[0] == "help" && w[1] == "secrets");
    if !((secrets.is_some() || help) && error.use_stderr()) {
        error.exit();
    }
    // The usage comes from the definition, so it repeats no argument.
    if error.kind() == clap::error::ErrorKind::MissingRequiredArgument
        && let Some(action) = secrets.and_then(|m| m.subcommand_name())
        && let Some(usage) = secrets_usage(action)
    {
        eprintln!("forge: missing arguments\n\n{usage}\n\nSee `forge secrets {action} --help`.");
        return std::process::ExitCode::from(2);
    }
    eprintln!(
        "forge: invalid arguments, see `forge secrets --help`; names come only from stdin, because arguments stay in shell histories"
    );
    std::process::ExitCode::from(2)
}

/// The usage of `forge secrets ACTION`, or nothing for an unknown action.
fn secrets_usage(action: &str) -> Option<String> {
    let mut command = Cli::command();
    command.build();
    let secrets = command.find_subcommand_mut("secrets")?;
    let usage = secrets.find_subcommand_mut(action)?.render_usage();
    Some(usage.to_string())
}

fn main() -> std::process::ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return usage(&error),
    };
    let dir = &cli.directory;
    let mut failed = false;
    let mut code = None;
    let result = match cli.command {
        Command::Artifact { action } => workflow::artifacts::run(dir, action, cli.json),
        Command::Checks(opts) => {
            operations::checks(dir, opts, cli.json).map(|passed| failed = !passed)
        }
        Command::Update { action } => update::run(dir, action, cli.json),
        Command::Migrate(options) => {
            git::Repo::open(dir).and_then(|repo| migrate::run(&repo, options, cli.json))
        }
        Command::Install(options) => install::run(dir, options, cli.json).map(|ok| failed = !ok),
        Command::Execute(options) => {
            git::Repo::open(dir).and_then(|repo| operations::advance(&repo, options, cli.json))
        }
        Command::Brainstorm(input) => workflow::artifact(dir, input, "brainstorm.md", cli.json),
        Command::Research(input) => workflow::artifact(dir, input, "research.md", cli.json),
        Command::Plan {
            session: Some(session),
            file: Some(file),
            apply,
            ..
        } => workflow::artifact(
            dir,
            workflow::Artifact {
                session,
                file,
                apply,
            },
            "plan.md",
            cli.json,
        ),
        Command::Diff {
            session,
            task: None,
        } => workflow::diff(dir, &session, cli.json),
        Command::Plan {
            action: Some(action),
            ..
        } => git::Repo::open(dir).and_then(|repo| draft::plan(&repo, action, cli.json)),
        Command::Task { action } => {
            git::Repo::open(dir).and_then(|repo| draft::task(&repo, action, cli.json))
        }
        Command::Session { action } => {
            git::Repo::open(dir).and_then(|repo| graph::session_command(&repo, action, cli.json))
        }
        Command::Analytics {
            session,
            recursive: false,
            prices,
        } => context::analytics(dir, session, prices, cli.json),
        cmd @ (Command::Tree { .. }
        | Command::Analytics {
            recursive: true, ..
        }
        | Command::Context {
            recursive: true, ..
        }) => git::Repo::open(dir).and_then(|repo| graph::projection(&repo, cmd, cli.json)),
        cmd @ (Command::Doctor { .. }
        | Command::Next { .. }
        | Command::Handoff { .. }
        | Command::Reconcile { .. }
        | Command::Gate { .. }
        | Command::Report { .. }
        | Command::Dispatch { .. }
        | Command::Integrate { .. }
        | Command::Retire { .. }) => {
            git::Repo::open(dir).and_then(|repo| operations::run(&repo, cmd, cli.json))
        }
        Command::Status { session: None } => context::status(dir, cli.json),
        Command::Overlaps {
            session,
            task,
            into,
        } => context::overlaps(dir, session, task, into, cli.json),
        Command::Constitution => constitution::show(dir, cli.json),
        Command::Plugins { check, action } => {
            plugins::run(dir, check, action, cli.json).map(|ok| failed = !ok)
        }
        Command::Secrets { action } => {
            secrets::run(dir, action, cli.json).map(|clean| failed = !clean)
        }
        Command::External(args) => {
            plugins::external(dir, &args, cli.json).map(|exit| code = Some(exit))
        }
        Command::Inbox { repos, only } => inbox::run(dir, &repos, only, cli.json),
        Command::Worktrees => {
            git::Repo::open(dir).and_then(|repo| context::worktrees(&repo, cli.json))
        }
        Command::Status { session: Some(id) } => {
            context::show(dir, Some(id), context::Query::Status, cli.json)
        }
        Command::Validate {
            session,
            apply,
            replace,
        } => workflow::validate(dir, &session, apply, replace.as_deref(), cli.json),
        Command::Context {
            session,
            task,
            limit,
            since,
            recursive: false,
            ..
        } => context::show(
            dir,
            session,
            context::Query::Context { task, limit, since },
            cli.json,
        ),
        cmd => git::Repo::open(dir).and_then(|repo| session::execute(&repo, cmd, cli.json)),
    };
    match result {
        Ok(()) if failed => std::process::ExitCode::FAILURE,
        Ok(()) => code.unwrap_or(std::process::ExitCode::SUCCESS),
        Err(message) => {
            if cli.json {
                println!("{}", serde_json::json!({"error":message}));
            } else {
                eprintln!("forge: {message}");
            }
            std::process::ExitCode::FAILURE
        }
    }
}
