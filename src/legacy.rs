//! Tolerant Markdown reader. Execution requires the stricter workflow validator.
use crate::{
    Result,
    model::{self, Batch, Effort, ReviewPolicy, Strategy, Task},
};
use std::collections::{BTreeMap, BTreeSet};

pub struct Legacy {
    pub title: String,
    pub review: Option<ReviewPolicy>,
    pub tasks: Vec<Task>,
    pub statuses: BTreeMap<String, String>,
    pub batches: BTreeMap<String, String>,
    pub order: Vec<Batch>,
    pub descriptions: BTreeMap<String, String>,
    pub creates_directory: BTreeSet<String>,
    pub annotated: BTreeSet<String>,
    pub notes: Vec<String>,
}

// Keep source line numbers for a targeted `git show` follow-up. Headings
// in example code or transcripts must not become handoff pointers.
pub fn last_heading(source: &str) -> Option<String> {
    let mut fence = None;
    let mut last = None;
    for (index, line) in source.lines().enumerate() {
        if fenced(line, &mut fence) {
            continue;
        }
        if let Some((hashes, heading)) = line.split_once(' ')
            && matches!(hashes, "##" | "###" | "####")
            && model::text(heading).is_ok()
        {
            last = Some((index + 1, heading));
        }
    }
    last.map(|(line, heading)| format!("status.md:{line} · {heading}"))
}

/// An open code block: its marker and how many of them opened it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fence {
    marker: char,
    width: usize,
}

/// Whether `line` belongs to a code block, its two fences included. As in
/// Markdown, a block ends at a line of only its own marker that is at least as
/// long as the opening one, so a longer fence can quote a shorter one.
pub fn fenced(line: &str, fence: &mut Option<Fence>) -> bool {
    let line = line.trim();
    if let Some(Fence { marker, width }) = *fence {
        if line.len() >= width && line.chars().all(|c| c == marker) {
            *fence = None;
        }
        return true;
    }
    *fence = ['`', '~'].into_iter().find_map(|marker| {
        let width = line.len() - line.trim_start_matches(marker).len();
        (width >= 3).then_some(Fence { marker, width })
    });
    fence.is_some()
}

/// Whether `source` has the section `## name` outside code blocks.
pub fn has_section(source: &str, name: &str) -> bool {
    let mut fence = None;
    source.lines().any(|line| {
        !fenced(line, &mut fence)
            && line
                .trim()
                .strip_prefix("## ")
                .is_some_and(|title| title.eq_ignore_ascii_case(name))
    })
}

fn field(lines: &[&str], label: &str) -> Result<String> {
    lookup(lines, label)?.ok_or_else(|| format!("missing or ambiguous {label}"))
}

/// Fields added after the reader shipped match only their exact list form,
/// so free text such as `Effort: 2h` in an older plan stays prose.
fn listed(lines: &[&str], label: &str) -> Result<Option<String>> {
    let prefix = format!("- **{label}**:");
    let mut found = None;
    for line in lines {
        let Some(value) = line.strip_prefix(&prefix) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() || found.as_deref().is_some_and(|v| v != value) {
            return Err(format!("missing or ambiguous {label}"));
        }
        found = Some(value.to_owned());
    }
    Ok(found)
}

/// An absent field is `None`; an empty or contradicting one is an error.
fn lookup(lines: &[&str], label: &str) -> Result<Option<String>> {
    let mut found = None;
    for (index, line) in lines.iter().enumerate() {
        let line = line.strip_prefix("- ").unwrap_or(line);
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = if key == label
            || key.strip_prefix("**").and_then(|k| k.strip_suffix("**")) == Some(label)
        {
            value
        } else if key.strip_prefix("**") == Some(label) && value.starts_with("**") {
            &value[2..]
        } else {
            continue;
        };
        let mut value = value.trim().to_owned();
        if label == "Files" && value.is_empty() {
            // Only a contiguous list of paths belongs to the field. Never
            // collect arbitrary inline code from descriptions or examples.
            for entry in &lines[index + 1..] {
                let Some(item) = entry.trim_start().strip_prefix("- ") else {
                    break;
                };
                if item.starts_with("**") || item.contains(": ") {
                    break;
                }
                if !value.is_empty() {
                    value.push_str(", ");
                }
                value.push_str(item);
            }
        }
        if value.is_empty() || found.as_ref().is_some_and(|v| v != &value) {
            return Err(format!("missing or ambiguous {label}"));
        }
        found = Some(value);
    }
    Ok(found)
}

fn list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|s| s.trim().trim_matches('`').into())
        .collect()
}

fn inline_tests(description: &str) -> Option<String> {
    let mut lines = description.lines();
    while let Some(line) = lines.next() {
        let line = line.trim().trim_start_matches("- ").trim_start_matches('*');
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key
            .trim_end_matches('*')
            .eq_ignore_ascii_case("tests included")
        {
            continue;
        }
        let note = std::iter::once(value.trim_start_matches('*').trim())
            .chain(lines.by_ref().map(str::trim).take_while(|line| {
                !line.is_empty() && !line.starts_with(['#', '>']) && !line.starts_with("- **")
            }))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if model::test_note(&note).is_ok() {
            return Some(note);
        }
    }
    None
}

fn task(header: &str, body: &[&str], result: &mut Legacy) -> Result<()> {
    let (name, title) = [":", " — ", " - "]
        .into_iter()
        .filter_map(|sep| header.split_once(sep))
        .min_by_key(|(name, _)| name.len())
        .ok_or("missing task title")?;
    let name = name.trim();
    model::id(name)?;
    model::text(title)?;
    let status = field(body, "Status")?;
    let kind = field(body, "Category")?;
    let deps = field(body, "Depends on")?;
    let files = field(body, "Files")?;
    // A malformed optional field is a note, so an older plan still parses
    // for migration and fails validation instead.
    let effort = match listed(body, "Effort") {
        Ok(None) => None,
        Err(e) => {
            result.notes.push(format!("{name}: {e}"));
            None
        }
        Ok(Some(value)) => {
            let parsed = Effort::parse(&value);
            if parsed.is_none() {
                result.notes.push(format!(
                    "{name}: unsupported effort {value:?}; expected mechanical or judgement"
                ));
            }
            parsed
        }
    };
    if field(body, "creates_directory").as_deref() == Ok("true") {
        result.creates_directory.insert(name.into());
    }
    let description = body
        .iter()
        .skip_while(|line| line.trim().is_empty())
        .skip_while(|line| !line.trim().is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let tests_included = inline_tests(&description);
    result
        .descriptions
        .insert(name.into(), description.trim().into());
    let status = match status.as_str() {
        "complete" | "completed" => "done",
        "cancelled" => "aborted",
        "planned" => "pending",
        "in-progress" => "in_progress",
        s if s.starts_with("dropped (") => {
            result.notes.push(format!("{name}: {s}"));
            "dropped"
        }
        s => s,
    };
    if !matches!(
        status,
        "pending"
            | "in_progress"
            | "done"
            | "failed"
            | "blocked"
            | "deferred"
            | "aborted"
            | "skipped"
            | "dropped"
    ) {
        return Err(format!("{name}: unsupported status {status:?}"));
    }
    let owns = if files == "none" {
        vec![]
    } else if files.contains('`') {
        let pieces: Vec<_> = files.split('`').collect();
        if pieces.len() % 2 == 0 {
            return Err(format!("{name}: unclosed file quote"));
        }
        if pieces
            .iter()
            .step_by(2)
            .any(|chunk| !chunk.trim_matches([' ', ',']).is_empty())
        {
            result.annotated.insert(name.into());
            result.notes.push(format!(
                "{name}: annotated Files field; consult plan.md for exact scope"
            ));
        }
        pieces
            .iter()
            .skip(1)
            .step_by(2)
            .map(|p| (*p).to_owned())
            .collect()
    } else {
        if files
            .split(',')
            .any(|p| p.trim().contains(char::is_whitespace))
        {
            result.annotated.insert(name.into());
            result
                .notes
                .push(format!("{name}: ambiguous unquoted file list"));
        }
        list(&files)
    };
    for path in &owns {
        model::safe_file(path)?;
    }
    result.tasks.push(Task {
        id: name.into(),
        title: title.trim().into(),
        kind,
        depends: if deps == "none" { vec![] } else { list(&deps) },
        owns,
        verify: vec![],
        tests: vec![],
        tests_included,
        issues: vec![],
        criteria: vec![],
        brief: None,
        effort,
        gates: vec![],
    });
    result.statuses.insert(name.into(), status.into());
    Ok(())
}

pub fn parse(source: &str) -> Result<Legacy> {
    let mut result = Legacy {
        title: String::new(),
        review: None,
        tasks: vec![],
        statuses: BTreeMap::new(),
        batches: BTreeMap::new(),
        order: vec![],
        descriptions: BTreeMap::new(),
        creates_directory: BTreeSet::new(),
        annotated: BTreeSet::new(),
        notes: vec![],
    };
    let mut section = "";
    let mut header = None;
    let mut body = Vec::new();
    let mut fence = None;
    let mut batch_ids = BTreeSet::new();
    let mut batch_table = false;
    let mut issues = BTreeMap::new();
    let mut preamble = vec![];
    let has_tasks_section = has_section(source, "tasks");
    for line in source.lines().chain(["## End"]) {
        let line = line.trim_end();
        if !line.starts_with('|') {
            batch_table = false;
        }
        if fenced(line, &mut fence) {
            continue;
        }
        if let Some(title) = line.strip_prefix("# ")
            && result.title.is_empty()
        {
            result.title = title.into();
        }
        if section.is_empty() && header.is_none() {
            preamble.push(line);
        }
        let subtask = line
            .strip_prefix("#### ")
            .filter(|h| h.starts_with('T') && h.contains(':'));
        if line.starts_with("## ") || line.starts_with("### ") || subtask.is_some() {
            if let Some(h) = header.take() {
                task(h, &body, &mut result).map_err(|e| format!("{h}: {e}"))?;
                body.clear();
            }
            if let Some(label) = line.strip_prefix("## ") {
                section = label;
            } else if let Some(h) = line.strip_prefix("### ").or(subtask)
                && (section.eq_ignore_ascii_case("tasks") || !has_tasks_section)
                && (h
                    .split_once(':')
                    .is_some_and(|(key, _)| model::id(key).is_ok())
                    || h.strip_prefix('T')
                        .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit())))
            {
                header = Some(h);
            }
        } else if section
            .split_whitespace()
            .next_back()
            .is_some_and(|s| s.eq_ignore_ascii_case("traceability"))
            && line.starts_with('|')
        {
            let mut cells = line.trim_matches('|').split('|').map(str::trim);
            if let (Some(task), Some(keys)) = (cells.next(), cells.next()) {
                let keys = list(keys);
                if keys.iter().all(|k| model::issue(k)) {
                    issues
                        .entry(task.trim_matches('`'))
                        .or_insert_with(BTreeSet::new)
                        .extend(keys);
                }
            }
        } else if (section.eq_ignore_ascii_case("execution batches") || !has_tasks_section)
            && line.starts_with('|')
        {
            let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
            if let [batch, tasks, strategy, ..] = cells.as_slice() {
                if batch.eq_ignore_ascii_case("batch") {
                    batch_table = tasks.eq_ignore_ascii_case("tasks")
                        && strategy.eq_ignore_ascii_case("strategy");
                    continue;
                }
                if !batch_table || batch.starts_with('-') || *tasks == "—" {
                    continue;
                }
                let mode = strategy.split_whitespace().next();
                if !matches!(mode, Some("parallel" | "sequential")) || !batch_ids.insert(*batch) {
                    return Err(format!("invalid batch row: {batch}"));
                }
                if mode != Some(*strategy) {
                    result.notes.push(format!("{batch}: {strategy}"));
                }
                result.order.push(Batch {
                    id: (*batch).into(),
                    tasks: list(tasks),
                    strategy: if mode == Some("parallel") {
                        Strategy::Parallel
                    } else {
                        Strategy::Sequential
                    },
                });
                for id in list(tasks) {
                    if result.batches.insert(id.clone(), (*batch).into()).is_some() {
                        return Err(format!("multiple batches for {id}"));
                    }
                }
            } else if batch_table {
                return Err("malformed batch row".into());
            }
        } else if header.is_some() {
            body.push(line);
        }
    }
    if fence.is_some() {
        return Err("unclosed code block".into());
    }
    // Plan-level fields live between the title and the first section.
    match listed(&preamble, "Review") {
        Ok(None) => {}
        Ok(Some(value)) => {
            result.review = ReviewPolicy::parse(&value);
            if result.review.is_none() {
                result.notes.push(format!(
                    "unsupported review policy {value:?}; expected cross-family"
                ));
            }
        }
        Err(e) => result.notes.push(e),
    }
    if result.tasks.is_empty() {
        return Err("no structured task records; expected ### T1: Title with Status, Category, Depends on and Files".into());
    }
    model::validate_graph(&result.tasks)?;
    for task in &mut result.tasks {
        if let Some(keys) = issues.remove(task.id.as_str()) {
            task.issues = keys.into_iter().collect();
        }
    }
    for key in result.batches.keys() {
        if !result.statuses.contains_key(key) {
            return Err(format!("batch references unknown task {key}"));
        }
    }
    for (key, status) in &result.statuses {
        if !result.batches.contains_key(key) && status != "dropped" {
            result.notes.push(format!("{key}: no recorded batch"));
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines of `source` outside code blocks, and whether one stays open.
    fn prose(source: &str) -> (Vec<&str>, bool) {
        let mut fence = None;
        let lines = source
            .lines()
            .filter(|line| !fenced(line, &mut fence))
            .collect();
        (lines, fence.is_some())
    }

    #[test]
    fn a_fence_closes_at_its_own_marker_and_length() {
        for (source, lines) in [
            ("````md\n```sh\nx\n```\n````\nafter", vec!["after"]),
            ("```\nx\n`````\nafter", vec!["after"]),
            ("~~~\n```\n~~~\nafter", vec!["after"]),
            ("  ```sh\n  x\n  ```  \nafter", vec!["after"]),
            ("``\nprose", vec!["``", "prose"]),
        ] {
            assert_eq!(prose(source), (lines, false), "{source:?}");
        }
        for source in ["````\nx\n```", "```\nx\n~~~", "```\nx\n``` sh"] {
            assert!(prose(source).1, "{source:?}");
        }
    }

    #[test]
    fn a_heading_in_a_code_block_is_no_section() {
        assert!(has_section("# P\n\n## Tasks\n", "tasks"));
        assert!(!has_section("# P\n\n```\n## Tasks\n```\n", "tasks"));
        assert!(!has_section("### Tasks\n", "tasks"));
        // The example does not switch the reader to plans with that section.
        let plan = "# P\n\n```md\n## Tasks\n```\n\n## Work\n\n### T1: One\n\n- **Status**: pending\n- **Category**: docs\n- **Files**: `a`\n- **Depends on**: none\n";
        assert_eq!(parse(plan).unwrap().tasks.len(), 1);
    }

    #[test]
    fn a_plan_can_quote_a_shorter_fence() {
        let plan = "# P\n\n## Tasks\n\n### T1: One\n\n- **Status**: pending\n- **Category**: docs\n- **Files**: `a`\n- **Depends on**: none\n\n````md\n```\n### T2: Quoted\n```\n````\n";
        let tasks = parse(plan).unwrap().tasks;
        assert_eq!(tasks.iter().map(|t| &t.id).collect::<Vec<_>>(), ["T1"]);
    }
}
