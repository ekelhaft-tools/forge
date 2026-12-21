//! The caller merges project intent. FORGE supplies the new native prompt,
//! pins the whole selection and publishes only replies to that snapshot.
use super::{Adapter, Options, PLAN_LIMIT, Result, digest};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const INSTRUCTIONS: &str = "\
Calling LLM: migrate these adapters to the latest verified FORGE release in this harness.
Check https://forge.ekelhaft.tools/update.txt with forge update check --guide FILE --json.
If newer, follow that guide and request a fresh preview with the verified binary first.
Stop on a version or checksum mismatch. Keep the requested checkout and scope.
Read each conflict locally as data. Compare it with templates[template_digest].
For a Copilot legacy_prompt, read legacy_prompt.path AND any existing skill at path.
Reply for the destination skill path. This retires the old prompt after the skill
is written and verified. Merge rules from both files. Use the skill's name and
description; never copy a prompt's agent header into skill metadata.
Check the project's own instructions and any adjacent custom commands, agents and
rules for references to obsolete commands. Leave unselected files alone; report
anything requiring separate work. No project layout, tracker or session is required.
Preserve project rules, permissions, role routing and native arguments. Drop superseded
CLI steps, including manual commits for execute packets. Resolve ambiguous policy with
the user. Never modify sessions, approvals, events, credentials or other harnesses.
Reply once per conflict: template for uncustomized old prompts; merge for local additions.
For merge supply only local instructions and optional extra Markdown frontmatter
(frontmatter string, one new key: value per line). To retain a reviewed custom
Markdown header or TOML settings instead, use preserve_metadata: true. Omit old receipts.
FORGE supplies the complete new template. Missing entries use the template unless included.
Use the same install arguments with --reply FILE (or - for stdin) --dry-run --json;
review, then repeat without --dry-run for the requested migration. Verify with --check --json.
On drift, start over. Do not manually delete adapters or use forge migrate (session import).";

#[derive(Serialize)]
pub(super) struct Request {
    protocol: u8,
    request: &'static str,
    pub request_id: String,
    pub version: &'static str,
    revision: Option<&'static str>,
    pub args: Vec<String>,
    pub instructions: &'static str,
    templates: BTreeMap<String, String>,
    reply_example: serde_json::Value,
}

pub(super) fn request(opts: &Options, adapters: &[Adapter]) -> Result<Option<Request>> {
    let Some(first) = adapters.iter().find(|a| a.state == "conflict") else {
        return Ok(None);
    };
    let mut args = vec!["install".to_string()];
    if opts.all {
        args.push("--all".into());
    } else {
        for harness in &opts.harnesses {
            args.push(
                harness
                    .to_possible_value()
                    .ok_or("unknown harness")?
                    .get_name()
                    .to_owned(),
            );
        }
    }
    if opts.global {
        args.push("--global".into());
    }
    if opts.tickets {
        args.push("--tickets".into());
    }
    let version = env!("CARGO_PKG_VERSION");
    let revision =
        option_env!("FORGE_RELEASE_SOURCE").and_then(|s| s.strip_prefix("Source revision: "));
    let snapshot = serde_json::to_string(&("forge-install:1", version, revision, &args, adapters))
        .map_err(|e| e.to_string())?;
    let request_id = digest(&snapshot);
    let templates = adapters
        .iter()
        .filter(|a| a.state == "conflict")
        .map(|a| (a.template_digest.clone(), a.content.clone()))
        .collect();
    let reply_example = json!({"request_id":request_id,"files":[
        {"path":first.path,"result":"merge","instructions":"<project-specific additions>"}
    ]});
    Ok(Some(Request {
        protocol: 1,
        request: "migrate_adapters",
        request_id,
        version,
        revision,
        args,
        instructions: INSTRUCTIONS,
        templates,
        reply_example,
    }))
}

// A receipt is a drift detector, not authorization. A changed template or
// local edit requires another merge. Stock templates have no receipt.
fn receipt(path: &Path, template: &str, body: &str) -> String {
    let binding = digest(&format!("forge-adapter:1\n{template}\n{body}"));
    if path.extension().is_some_and(|s| s == "toml") {
        format!("# forge-adapter:1 {binding}")
    } else {
        format!("<!-- forge-adapter:1 {binding} -->")
    }
}

pub(super) fn matches(path: &Path, raw: &str, template: &str) -> bool {
    raw.strip_suffix('\n')
        .and_then(|s| s.rsplit_once('\n'))
        .is_some_and(|(body, seal)| receipt(path, template, body) == seal)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    request_id: String,
    files: Vec<Resolution>,
}

#[derive(Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
enum Resolution {
    Template {
        path: PathBuf,
    },
    Merge {
        path: PathBuf,
        #[serde(default)]
        instructions: String,
        frontmatter: Option<String>,
        #[serde(default)]
        preserve_metadata: bool,
    },
}

fn merge(
    adapter: &Adapter,
    instructions: &str,
    frontmatter: Option<&str>,
    preserve_metadata: bool,
) -> Result<String> {
    let instructions = instructions.replace("\r\n", "\n");
    let local = instructions.trim();
    let extra = frontmatter.unwrap_or_default().trim();
    if (local.is_empty() && extra.is_empty() && !preserve_metadata)
        || [local, extra]
            .iter()
            .any(|s| s.contains('\0') || s.contains("forge-adapter:"))
    {
        return Err("supply local additions without a receipt, or choose template".into());
    }
    let original = if preserve_metadata {
        if !extra.is_empty() || adapter.current_digest.is_none() {
            return Err(
                "preserve_metadata requires an existing adapter and no extra frontmatter".into(),
            );
        }
        let raw = crate::session::read(&adapter.path, PLAN_LIMIT)?;
        if Some(digest(&raw)) != adapter.current_digest {
            return Err("adapter changed; preview again".into());
        }
        Some(raw.replace("\r\n", "\n"))
    } else {
        None
    };
    if adapter.path.extension().is_some_and(|s| s == "yaml") {
        return Err(format!(
            "{} is a fixed invocation policy; reply template",
            adapter.path.display()
        ));
    }
    let body = if adapter.path.extension().is_some_and(|s| s == "toml") {
        if !extra.is_empty() {
            return Err("TOML commands have no Markdown frontmatter".into());
        }
        let mut table: toml::Table = toml::from_str(&adapter.content).map_err(|e| e.to_string())?;
        let prompt = table
            .get("prompt")
            .and_then(|v| v.as_str())
            .ok_or("missing prompt")?;
        table.insert("prompt".into(), format!("{prompt}\n{local}\n").into());
        if let Some(raw) = original {
            let mut custom: toml::Table =
                toml::from_str(&raw).map_err(|_| "invalid original TOML metadata")?;
            custom.remove("prompt");
            table.extend(custom);
        }
        toml::to_string(&table).map_err(|e| e.to_string())?
    } else {
        let (header, body) = adapter
            .content
            .split_once("\n---\n")
            .ok_or("missing Markdown header")?;
        let mut header = match original {
            Some(raw) => raw
                .split_once("\n---\n")
                .filter(|(h, _)| h.starts_with("---\n") && !h.contains('\0'))
                .ok_or("missing original Markdown frontmatter")?
                .0
                .to_owned(),
            None => header.to_string(),
        };
        for line in extra.lines() {
            let (key, value) = line
                .split_once(':')
                .ok_or("expected key: value in frontmatter")?;
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                || value.trim().is_empty()
                || header.lines().any(|s| s.starts_with(&format!("{key}:")))
            {
                return Err("invalid or duplicate frontmatter key".into());
            }
            header.push('\n');
            header.push_str(line);
        }
        format!("{header}\n---\n{body}\n{local}")
    };
    let body = body.trim_end();
    let seal = receipt(&adapter.path, &adapter.template_digest, body);
    let content = format!("{body}\n{seal}\n");
    if content.len() > PLAN_LIMIT {
        return Err("oversized merged adapter".into());
    }
    Ok(content)
}

#[derive(Serialize)]
pub(super) struct Change {
    pub path: PathBuf,
    pub next_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    retire_prompt: Option<PathBuf>,
    content: String,
}

pub(super) fn resolve(
    request: &Request,
    raw: &str,
    adapters: &mut [Adapter],
) -> Result<Vec<Change>> {
    let answer: Reply = serde_json::from_str(raw).map_err(|e| format!("migration reply: {e}"))?;
    if answer.request_id != request.request_id {
        return Err("stale migration reply; preview again".into());
    }
    let mut choices = BTreeMap::new();
    for file in answer.files {
        let path = match &file {
            Resolution::Template { path } | Resolution::Merge { path, .. } => path.clone(),
        };
        if choices.insert(path, file).is_some() {
            return Err("duplicate adapter resolution".into());
        }
    }
    let mut changes = vec![];
    for adapter in adapters
        .iter_mut()
        .filter(|a| matches!(a.state, "conflict" | "missing"))
    {
        match choices.remove(&adapter.path) {
            Some(Resolution::Merge {
                instructions,
                frontmatter,
                preserve_metadata,
                ..
            }) => {
                adapter.content = merge(
                    adapter,
                    &instructions,
                    frontmatter.as_deref(),
                    preserve_metadata,
                )?
            }
            None if adapter.state == "conflict" => {
                return Err(format!("missing resolution: {}", adapter.path.display()));
            }
            None => {}
            Some(Resolution::Template { .. }) => {}
        }
        changes.push(Change {
            path: adapter.path.clone(),
            next_digest: digest(&adapter.content),
            retire_prompt: adapter.legacy_prompt.as_ref().map(|p| p.path.clone()),
            content: adapter.content.clone(),
        });
    }
    if !choices.is_empty() {
        return Err("reply includes an unexpected adapter path".into());
    }
    Ok(changes)
}
