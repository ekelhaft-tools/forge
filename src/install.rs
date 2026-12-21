//! Install a common workflow and harness-native commands for each phase.
mod migration;

use crate::{
    Result,
    git::{PLAN_LIMIT, Repo},
    session,
};
use clap::{Args, ValueEnum};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const SKILL: &str = include_str!("../adapters/forge-workflow.md");
const TICKETS: &str = include_str!("../adapters/forge-tickets.md");
const CONTEXT: &str = include_str!("../.opencode/commands/forge-context.md");
const EXECUTE: &str = include_str!("../.opencode/commands/forge-execute.md");
const PROJECT_BIN: &str = "`forge` on PATH";
// Phases that change state or discard work. Skill harnesses must not start
// them on their own; Claude commands already carry disable-model-invocation.
const USER_ONLY: [&str; 2] = ["execute", "abort"];
// Codex ignores SKILL.md invocation keys and reads this policy file instead.
const CODEX_POLICY: &str = "policy:\n  allow_implicit_invocation: false\n";

const PHASES: &[(&str, &str, &str)] = &[
    (
        "artifact",
        "List, read and edit FORGE session Markdown",
        "Use forge artifact list SESSION --json or forge artifact show SESSION NAME --json. Preview add or update with --file FILE, or remove with no file. Review the diff and ask before replacing or deleting work. For authorized changes add --apply, and for updates and removals pass --digest CURRENT from show. Use validate for generated validation.md, execute for status.md and abort for aborted.md. Report stale validation and never invent approvals.",
    ),
    (
        "brainstorm",
        "Explore a FORGE topic without writing code",
        "Ask for a missing topic. Use a short session ID and .forge/templates/brainstorm.md if present. Present alternatives, trade-offs and costs. Let the human choose. No tasks or code. Record brainstorm.md with forge brainstorm SESSION --file FILE.",
    ),
    (
        "research",
        "Investigate the chosen FORGE direction",
        "Read brainstorm.md and the human choice. Ask if unclear. Use .forge/templates/research.md if present. Cite local paths and lines, relevant external docs, contracts, tests, constraints and open questions. Record research.md with forge research SESSION --file FILE. No implementation or invented decisions.",
    ),
    (
        "plan",
        "Plan typed FORGE tasks and ordered batches",
        "Act as architect. Require brainstorm.md, research.md and resolved questions. Read .forge/templates/plan.md and the project's plan rules if present. Record plan.md with forge plan SESSION --file FILE. Use the workflow skill's schema. Report the critical path and batches; never implement or approve.",
    ),
    (
        "validate",
        "Check the plan and record the FORGE verdict",
        "Read the plan rules. Run forge validate SESSION --json, then --apply to record validation.md when authorized. Preserve existing verdicts without explicit replacement approval. Report every error and warning. Never fix the plan or acknowledge warnings for the user.",
    ),
    (
        "checks",
        "Preview or run the committed FORGE checks for a session or task",
        "Use forge checks SESSION --json, adding --task TASK for a pending checks request and --block 1,3 for selected fences. Read the committed checks.md at the reported revision. Distinguish entry points from helpers and examples. Run only the authorized selection on the project's designated host by repeating the preview with --apply --digest DIGEST. Report the executed blocks, log hashes and outcome. For task checks return only the resulting reply to forge execute, including on failure. Never infer a pass from a preview.",
    ),
    (
        "status",
        "Summarize committed FORGE sessions",
        "Run forge status --json or forge status SESSION --json. Read-only. Show workflow phase, completed/total tasks, update time, errors and sessions inactive over 14 days.",
    ),
    (
        "diff",
        "Audit a FORGE session against its baseline",
        "Run forge diff SESSION --json. Read-only. Report the baseline, counts, per-task changes, scope leaks and missed promises. If no baseline is recorded, stop. Do not guess one.",
    ),
    (
        "abort",
        "Record a FORGE abort while preserving work",
        "Show phase and task counts, ask for a reason and confirm intent. Use forge abort SESSION --by ACTOR --reason REASON. Preserve work by default. Require separate confirmation of exact registered paths for cleanup; never delete branches without showing affected commits and obtaining the repository's second confirmation.",
    ),
];

// Build the catalog once. Harness selection only changes the native wrapper,
// argument placeholder and location, never the available operations.
fn entries(binary: &str) -> Result<Vec<(&'static str, &'static str, String)>> {
    let mut entries = Vec::new();
    for (name, template) in [("context", CONTEXT), ("execute", EXECUTE)] {
        let (header, body) = template
            .split_once("\n---\n")
            .ok_or("missing command body")?;
        let description = header
            .lines()
            .find_map(|s| s.strip_prefix("description: "))
            .ok_or("missing command description")?;
        entries.push((name, description, body.replace(PROJECT_BIN, binary)));
    }
    for &(name, description, instructions) in PHASES {
        let body = format!(
            "\nInput: `$ARGUMENTS`. Load forge-workflow. Follow .forge/workflows/README.md when present. Use .forge/sessions/<id>/ and preserve user decisions. Ask for any required missing input. The CLI is optional; use FORGE_BIN or {binary} if installed. Preview first; never overwrite existing work or invent authorization.\n\n{instructions}\n"
        );
        entries.push((name, description, body));
    }
    Ok(entries)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
enum Harness {
    Opencode,
    #[value(alias = "claude-code")]
    Claude,
    Codex,
    Cursor,
    Gemini,
    // Google's successor to Gemini CLI for free and consumer accounts. It reads
    // skills only and exposes each one as a /<skill-name> slash command.
    #[value(alias = "agy")]
    Antigravity,
    Copilot,
    Kiro,
}

impl Harness {
    fn entry(self, name: &str, description: &str, body: &str) -> Result<(String, String)> {
        let from_chat = || body.replace("`$ARGUMENTS`", "the arguments supplied by the user");
        let hint = match name {
            "artifact" => "<list|show|add|update|remove> <session-id> [name]",
            "brainstorm" => "<topic>",
            "status" => "[session-id]",
            "context" => "<session-id> [task-id]",
            "checks" => "<session-id> [--task TASK] [--block N,...]",
            _ => "<session-id>",
        };
        Ok(match self {
            Self::Opencode => (
                format!("commands/forge-{name}.md"),
                format!("---\ndescription: {description}\nsubagent: false\n---\n{body}"),
            ),
            Self::Claude => (
                format!("commands/forge-{name}.md"),
                format!(
                    "---\ndescription: {description}\nargument-hint: '{hint}'\ndisable-model-invocation: true\n---\n{body}"
                ),
            ),
            Self::Gemini => {
                let prompt = body.replace("$ARGUMENTS", "{{args}}");
                let config = BTreeMap::from([("description", description), ("prompt", &prompt)]);
                (
                    format!("commands/forge-{name}.toml"),
                    toml::to_string(&config).map_err(|e| e.to_string())?,
                )
            }
            Self::Codex | Self::Cursor | Self::Antigravity | Self::Kiro | Self::Copilot => {
                let user_only = USER_ONLY.contains(&name);
                // Cursor and Copilot honour the key, Antigravity documents it for
                // plugin skills and Codex ignores it. Kiro documents no such key,
                // so it keeps the standard fields and relies on the description.
                let lock = if user_only && self != Self::Kiro {
                    "disable-model-invocation: true\n"
                } else {
                    ""
                };
                let note = if user_only {
                    ". Only when the user explicitly asks for it"
                } else {
                    ""
                };
                (
                    format!("skills/forge-{name}/SKILL.md"),
                    format!(
                        "---\nname: forge-{name}\ndescription: {description}{note}\n{lock}---\n{}",
                        from_chat()
                    ),
                )
            }
        })
    }
}

#[derive(Args)]
pub struct Options {
    /// Harnesses to install. Omit to discover existing FORGE adapters in this scope.
    #[arg(value_enum, value_delimiter = ',', conflicts_with = "all")]
    harnesses: Vec<Harness>,
    /// Select all supported harnesses.
    #[arg(long)]
    all: bool,
    /// Also install a portable skill for user-assisted ticket connector setup.
    #[arg(long)]
    tickets: bool,
    /// Install for the current user instead of the Git project.
    #[arg(long)]
    global: bool,
    /// Show planned paths without writing.
    #[arg(long, conflicts_with = "check")]
    dry_run: bool,
    /// Require current templates or matching migrated adapters. Never write.
    #[arg(long)]
    check: bool,
    /// Apply a migration reply from this harness; use - for stdin. Combine with --dry-run to preview.
    #[arg(long, conflicts_with = "check")]
    reply: Option<PathBuf>,
}

#[derive(Serialize)]
struct LegacyPrompt {
    path: PathBuf,
    digest: String,
}

#[derive(Serialize)]
struct Adapter {
    harness: Harness,
    path: PathBuf,
    state: &'static str,
    current_digest: Option<String>,
    template_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    legacy_prompt: Option<LegacyPrompt>,
    #[serde(skip)]
    content: String,
}

fn digest(data: &str) -> String {
    blake3::hash(data.as_bytes()).to_hex().to_string()
}

fn absolute(path: PathBuf) -> Result<PathBuf> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(format!(
            "expected an absolute installation root: {}",
            path.display()
        ));
    }
    Ok(path)
}

// Inspect parents from the outside in, including on dry runs. A checkout
// must not redirect an adapter write through a symlink.
pub fn parents(dir: &Path, create: bool) -> Result<()> {
    let mut current = PathBuf::new();
    for part in dir.components() {
        current.push(part);
        if matches!(part, std::path::Component::Prefix(_)) {
            continue;
        }
        match current.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(format!("not a real directory: {}", current.display())),
            Err(e) if e.kind() == ErrorKind::NotFound && create => {
                fs::create_dir(&current).map_err(|e| format!("{}: {e}", current.display()))?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(format!("{}: {e}", current.display())),
        }
    }
    Ok(())
}

fn read_adapter(path: &Path) -> Result<Option<String>> {
    parents(path.parent().ok_or("missing adapter parent")?, false)?;
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
        Ok(meta) if meta.is_file() => {
            let raw = session::read(path, PLAN_LIMIT)?;
            if raw.contains('\0') {
                return Err(format!("binary adapter conflict: {}", path.display()));
            }
            Ok(Some(raw))
        }
        Ok(_) => Err(format!(
            "unsafe adapter conflict: {} is not a regular file",
            path.display()
        )),
    }
}

impl Adapter {
    // Keep the new skill as the reply destination. Snapshot both files even
    // when the project already has a skill with the same name.
    fn include_prompt(&mut self, path: PathBuf) -> Result<()> {
        if let Some(raw) = read_adapter(&path)? {
            self.legacy_prompt = Some(LegacyPrompt {
                path,
                digest: digest(&raw),
            });
            self.state = "conflict";
        }
        Ok(())
    }

    // OpenCode also loads the legacy singular command directory and flat
    // skills. Upgrade the actual file in place: a second copy could shadow it.
    fn native(harness: Harness, base: &Path, relative: &str, content: String) -> Result<Self> {
        let current = Self::inspect(harness, base.join(relative), content)?;
        if harness != Harness::Opencode {
            return Ok(current);
        }
        let alternate = if let Some(file) = relative.strip_prefix("commands/") {
            base.join("command").join(file)
        } else if let Some(skill) = relative.strip_suffix("/SKILL.md") {
            base.join(format!("{skill}.md"))
        } else {
            return Ok(current);
        };
        let legacy = Self::inspect(harness, alternate, current.content.clone())?;
        match (
            current.current_digest.is_some(),
            legacy.current_digest.is_some(),
        ) {
            (true, true) => Err(format!(
                "ambiguous adapter: both {} and {} exist; resolve the duplicate before installing",
                current.path.display(),
                legacy.path.display()
            )),
            (false, true) => Ok(legacy),
            _ => Ok(current),
        }
    }

    fn inspect(harness: Harness, path: PathBuf, content: String) -> Result<Self> {
        let template_digest = digest(&content);
        let (state, current_digest) = match read_adapter(&path)? {
            None => ("missing", None),
            Some(raw) => {
                // Git can check out committed adapters with CRLF on another host.
                // Still bind a pending reply to the exact bytes inspected here.
                let normalized = raw.replace("\r\n", "\n");
                let state = if normalized == content {
                    "current"
                } else if migration::matches(&path, &normalized, &template_digest) {
                    "adapted"
                } else {
                    "conflict"
                };
                (state, Some(digest(&raw)))
            }
        };
        Ok(Self {
            harness,
            path,
            state,
            current_digest,
            template_digest,
            legacy_prompt: None,
            content,
        })
    }

    fn install(&mut self) -> Result<()> {
        if matches!(self.state, "missing" | "conflict") {
            let dir = self.path.parent().ok_or("missing adapter parent")?;
            parents(dir, self.current_digest.is_none())?;
            let name = self
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("invalid adapter name")?;
            if let Some(expected) = &self.current_digest {
                let before = session::read(&self.path, PLAN_LIMIT)?;
                if digest(&before) != *expected {
                    return Err(format!(
                        "{} changed; refresh migration",
                        self.path.display()
                    ));
                }
                session::replace(&self.path, &before, &self.content)?;
            } else {
                session::write_new(dir, name, self.content.as_bytes())?;
            }
            if let Some(prompt) = &self.legacy_prompt {
                if read_adapter(&self.path)?.as_ref() != Some(&self.content)
                    || read_adapter(&prompt.path)?.is_none_or(|raw| digest(&raw) != prompt.digest)
                {
                    return Err(format!(
                        "retaining {}; refresh migration",
                        prompt.path.display()
                    ));
                }
                fs::remove_file(&prompt.path)
                    .map_err(|e| format!("{}: {e}", prompt.path.display()))?;
            }
            self.state = if self.state == "conflict" {
                "migrated"
            } else {
                "installed"
            };
            self.current_digest = Some(digest(&self.content));
        }
        Ok(())
    }
}

pub fn home() -> Result<PathBuf> {
    let path = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .ok_or("no user home directory")?;
    absolute(PathBuf::from(path))
}

pub fn run(dir: &Path, mut opts: Options, json: bool) -> Result<bool> {
    // Take the snapshot after reading stdin, even if the caller kept the pipe open.
    let reply = opts.reply.as_deref().map(session::read_reply).transpose()?;
    let (root, binary) = if opts.global {
        let home = home()?;
        let exe = env::current_exe().map_err(|e| e.to_string())?;
        let path = exe.to_str().ok_or("executable path is not UTF-8")?;
        if path.contains(['`', '\'', '$']) || path.chars().any(char::is_control) {
            return Err("unsupported characters in executable path".into());
        }
        (home, format!("`'{path}'`"))
    } else {
        (Repo::root(dir)?, PROJECT_BIN.to_string())
    };
    let discover = !opts.all && opts.harnesses.is_empty();
    if opts.all || discover {
        opts.harnesses = Harness::value_variants().to_vec();
    }
    opts.harnesses.sort();
    opts.harnesses.dedup();
    let skill = SKILL.replace("{{binary}}", &binary);
    let entries = entries(&binary)?;
    let mut adapters = Vec::new();
    for &harness in &opts.harnesses {
        let base = match harness {
            Harness::Opencode if opts.global => {
                let config = env::var_os("XDG_CONFIG_HOME")
                    .filter(|p| !p.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| root.join(".config"));
                absolute(config)?.join("opencode")
            }
            Harness::Opencode => root.join(".opencode"),
            Harness::Claude => root.join(".claude"),
            Harness::Codex => root.join(".agents"),
            Harness::Cursor => root.join(".cursor"),
            Harness::Gemini => root.join(".gemini"),
            // The App, CLI and IDE share ~/.gemini/config/skills. Projects use
            // .agents/skills, the same directory as Codex.
            Harness::Antigravity if opts.global => root.join(".gemini").join("config"),
            Harness::Antigravity => root.join(".agents"),
            Harness::Copilot if opts.global => root.join(".copilot"),
            Harness::Copilot => root.join(".github"),
            Harness::Kiro => root.join(".kiro"),
        };
        adapters.push(Adapter::native(
            harness,
            &base,
            "skills/forge-workflow/SKILL.md",
            skill.clone(),
        )?);
        if opts.tickets {
            adapters.push(Adapter::native(
                harness,
                &base,
                "skills/forge-tickets/SKILL.md",
                TICKETS.replace("{{binary}}", &binary),
            )?);
        }
        for (name, description, body) in &entries {
            let (path, command) = harness.entry(name, description, body)?;
            let mut adapter = Adapter::native(harness, &base, &path, command)?;
            if harness == Harness::Copilot && !opts.global {
                adapter.include_prompt(base.join(format!("prompts/forge-{name}.prompt.md")))?;
            }
            adapters.push(adapter);
            if harness == Harness::Codex && USER_ONLY.contains(name) {
                adapters.push(Adapter::native(
                    harness,
                    &base,
                    &format!("skills/forge-{name}/agents/openai.yaml"),
                    CODEX_POLICY.to_string(),
                )?);
            }
        }
    }
    // Codex and Antigravity both read a project's .agents/skills. Inspect and
    // write each shared file once, under the first selected harness.
    let mut unique: Vec<Adapter> = Vec::with_capacity(adapters.len());
    for adapter in adapters {
        match unique.iter().find(|a| a.path == adapter.path) {
            Some(kept) if kept.content == adapter.content => {}
            Some(_) => {
                return Err(format!(
                    "conflicting templates for {}",
                    adapter.path.display()
                ));
            }
            None => unique.push(adapter),
        }
    }
    let mut adapters = unique;
    if discover {
        opts.harnesses.retain(|h| {
            adapters
                .iter()
                .any(|a| a.harness == *h && a.state != "missing")
        });
        if opts.harnesses.is_empty() {
            return Err("no existing FORGE adapters in this scope; select a harness, e.g. forge install codex, or use --all".into());
        }
        adapters.retain(|a| opts.harnesses.contains(&a.harness));
    }
    let packet = migration::request(&opts, &adapters)?;
    let preview = if let Some(raw) = reply {
        let request = packet
            .as_ref()
            .ok_or("stale migration reply; no conflicts remain")?;
        Some(migration::resolve(request, &raw, &mut adapters)?)
    } else {
        None
    };
    let waiting = packet.is_some() && preview.is_none();
    let missing = adapters.iter().any(|a| a.state == "missing");
    let error = if waiting && !opts.dry_run {
        Some("adapter conflict; migration requested, no adapters written")
    } else if opts.check && missing {
        Some("missing adapters; run install without --check")
    } else {
        None
    };
    if !opts.dry_run && !opts.check && !waiting {
        for entry in &mut adapters {
            entry.install()?;
        }
    }
    let status = if waiting {
        "waiting"
    } else if opts.check && missing {
        "missing"
    } else if opts.dry_run {
        "preview"
    } else {
        "ready"
    };
    let migration = packet.filter(|_| waiting);
    if json {
        println!(
            "{}",
            json!({"global":opts.global,"dry_run":opts.dry_run,"check":opts.check,"adapters":adapters,
                "status":status,"error":error,"migration":migration,"changes":preview})
        );
    } else {
        for entry in adapters {
            println!("{}\t{}", entry.state, entry.path.display());
            if let Some(prompt) = entry.legacy_prompt {
                let action = if entry.state == "migrated" {
                    "retired"
                } else {
                    "retire on migration"
                };
                println!("  {action}\t{}", prompt.path.display());
            }
        }
        if let Some(request) = migration {
            println!(
                "\nFORGE {} · migration {} · no adapters written\n{}",
                request.version, request.request_id, request.instructions
            );
            println!(
                "Read templates and reply format: forge {} --dry-run --json",
                request.args.join(" ")
            );
        } else if let Some(changes) = preview {
            for change in changes {
                println!("{} → {}", change.path.display(), change.next_digest);
            }
        } else if let Some(message) = error {
            eprintln!("{message}");
        }
        if opts.tickets && !opts.check && !opts.dry_run && !waiting {
            println!("Ask your harness: Use forge-tickets to set up my ticket system.");
        }
        if !opts.global {
            println!("Set FORGE_BIN to the standalone executable when using an existing wrapper.");
        }
    }
    Ok(error.is_none())
}
