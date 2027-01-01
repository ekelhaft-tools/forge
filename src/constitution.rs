//! The repository constitution: principles every plan answers before
//! approval. FORGE never judges whether work follows an article. It checks
//! that each applicable article has an answer, pins the file in the
//! validation report and hands the articles to implementers and reviewers.
use crate::{
    Result,
    git::{Blobs, Repo},
    legacy, model,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const FILE: &str = ".forge/constitution.md";
/// Articles travel in every packet, so the file stays small.
pub const LIMIT: usize = 32 * 1024;
/// The plan section that answers the articles.
pub const SECTION: &str = "Constitution check";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Article {
    pub id: String,
    pub title: String,
    /// The article body without its `Applies to` line.
    pub text: String,
    /// Path prefixes; empty when the article applies to every plan.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub applies: Vec<String>,
}

impl Article {
    /// Whether a plan or task owning `paths` must answer this article.
    pub fn covers<'a>(&self, paths: impl IntoIterator<Item = &'a String>) -> bool {
        if self.applies.is_empty() {
            return true;
        }
        paths.into_iter().any(|path| {
            self.applies.iter().any(|prefix| {
                path == prefix
                    || path
                        .strip_prefix(prefix.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            })
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Constitution {
    /// SHA-256 of the committed file, pinned in validation reports.
    pub sha256: String,
    pub articles: Vec<Article>,
}

impl Constitution {
    pub fn parse(raw: &str) -> Result<Self> {
        let mut articles: Vec<Article> = vec![];
        // Each line with whether it belongs to a code block.
        let mut body: Vec<(&str, bool)> = vec![];
        let mut fence = None;
        let finish = |articles: &mut Vec<Article>, body: &mut Vec<(&str, bool)>| -> Result<()> {
            let Some(article) = articles.last_mut() else {
                body.clear();
                return Ok(());
            };
            let mut applies = None;
            let mut text = vec![];
            for (line, code) in body.drain(..) {
                if let Some(value) = line.strip_prefix("- **Applies to**:")
                    && !code
                {
                    if applies.is_some() {
                        return Err(format!("{}: more than one Applies to line", article.id));
                    }
                    applies = Some(prefixes(&article.id, value)?);
                } else {
                    text.push(line);
                }
            }
            article.applies = applies.unwrap_or_default();
            article.text = text.join("\n").trim().to_owned();
            Ok(())
        };
        for line in raw.lines() {
            let line = line.trim_end();
            if legacy::fenced(line, &mut fence) {
                body.push((line, true));
                continue;
            }
            let Some(heading) = line.strip_prefix("## ") else {
                body.push((line, false));
                continue;
            };
            finish(&mut articles, &mut body)?;
            let (id, title) = heading
                .split_once(':')
                .map(|(id, title)| (id.trim(), title.trim()))
                .ok_or_else(|| format!("{FILE}: expected \"## ID: Title\", found {heading:?}"))?;
            model::id(id).map_err(|e| format!("{FILE}: {e}"))?;
            model::text(title).map_err(|e| format!("{FILE}: {id}: {e}"))?;
            if articles.iter().any(|a| a.id.eq_ignore_ascii_case(id)) {
                return Err(format!("{FILE}: duplicate article {id}"));
            }
            articles.push(Article {
                id: id.into(),
                title: title.into(),
                text: String::new(),
                applies: vec![],
            });
        }
        if fence.is_some() {
            return Err(format!("{FILE}: unclosed code block"));
        }
        finish(&mut articles, &mut body)?;
        if articles.is_empty() {
            return Err(format!(
                "{FILE}: no articles; add \"## C1: Title\" sections"
            ));
        }
        Ok(Self {
            sha256: format!("{:x}", Sha256::digest(raw.as_bytes())),
            articles,
        })
    }

    /// The file committed at `rev`; `None` when the repository has none.
    pub fn load(blobs: &mut Blobs, rev: &str) -> Result<Option<Self>> {
        blobs
            .read(rev, FILE, LIMIT)
            .map_err(|e| format!("{FILE}: {e}"))?
            .map(|raw| Self::parse(&raw))
            .transpose()
    }

    pub fn at(repo: &Repo, rev: &str) -> Result<Option<Self>> {
        Self::load(&mut Blobs::open(&repo.root)?, rev)
    }

    /// Articles that apply to work owning `paths`.
    pub fn covering<'a>(&'a self, paths: &'a [String]) -> impl Iterator<Item = &'a Article> + 'a {
        self.articles.iter().filter(move |a| a.covers(paths))
    }
}

/// The articles covering a task's paths, each with the plan's answer, for
/// implementer and reviewer packets; `None` when none applies.
pub fn packet(
    constitution: &Constitution,
    plan: &crate::model::Plan,
    owns: &[String],
) -> Option<serde_json::Value> {
    let articles: Vec<serde_json::Value> = constitution
        .covering(owns)
        .map(|a| {
            let mut row = serde_json::json!(a);
            if let Some(answer) = plan.constitution.get(&a.id) {
                row["answer"] = serde_json::json!(answer);
            }
            row
        })
        .collect();
    (!articles.is_empty()).then(|| serde_json::json!(articles))
}

fn prefixes(id: &str, value: &str) -> Result<Vec<String>> {
    let mut out = vec![];
    for item in value.split(',') {
        let path = item.trim().trim_matches('`').trim_end_matches('/');
        model::safe_file(path).map_err(|e| format!("{FILE}: {id}: {e}"))?;
        out.push(path.to_owned());
    }
    model::unique(&out, "Applies to path").map_err(|e| format!("{FILE}: {id}: {e}"))?;
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Complies,
    NotApplicable,
    Exception,
}

/// Parse an answer: `complies`, `not applicable` or `exception`, then
/// ` — ` and a note. The note is required except for `complies`.
pub fn answer(raw: &str) -> Result<Verdict> {
    let (verdict, note) = match raw.split_once('—') {
        Some((verdict, note)) => (verdict.trim(), note.trim()),
        None => (raw.trim(), ""),
    };
    let verdict = match verdict.to_ascii_lowercase().as_str() {
        "complies" => Verdict::Complies,
        "not applicable" => Verdict::NotApplicable,
        "exception" => Verdict::Exception,
        _ => {
            return Err(format!(
                "expected complies, not applicable or exception, then \" — \" and a note, \
                 found {verdict:?}"
            ));
        }
    };
    if verdict != Verdict::Complies && note.is_empty() {
        return Err("explain after \" — \" why".into());
    }
    if !note.is_empty() {
        model::text(note)?;
    }
    Ok(verdict)
}

/// The `## Constitution check` section of a Markdown plan as article ID to
/// answer; `None` when the plan has no such section.
pub fn section(plan: &str) -> Result<Option<BTreeMap<String, String>>> {
    let mut found = None;
    let mut inside = false;
    let mut fence = None;
    for line in plan.lines() {
        let line = line.trim_end();
        if legacy::fenced(line, &mut fence) {
            continue;
        }
        if let Some(heading) = line.strip_prefix("## ") {
            inside = heading.trim().eq_ignore_ascii_case(SECTION);
            if inside && found.is_some() {
                return Err(format!("more than one {SECTION} section"));
            }
            if inside {
                found = Some(BTreeMap::new());
            }
            continue;
        }
        let Some(answers) = found.as_mut().filter(|_| inside) else {
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        let item = line
            .strip_prefix("- ")
            .ok_or_else(|| format!("{SECTION}: expected \"- ID: answer\", found {line:?}"))?;
        let (id, value) = item
            .split_once(':')
            .ok_or_else(|| format!("{SECTION}: expected \"- ID: answer\", found {line:?}"))?;
        let id = id.trim().trim_matches('`').to_owned();
        model::id(&id).map_err(|e| format!("{SECTION}: {e}"))?;
        if answers
            .insert(id.clone(), value.trim().to_owned())
            .is_some()
        {
            return Err(format!("{SECTION}: {id} answered twice"));
        }
    }
    Ok(found)
}

/// A finding about a plan's answers.
#[derive(Debug, PartialEq, Eq)]
pub struct Issue {
    pub error: bool,
    pub message: String,
}

/// Compare a plan's answers with the constitution. `paths` are every path the
/// plan's tasks own; articles limited to other paths need no answer.
pub fn review(
    constitution: Option<&Constitution>,
    answers: Option<&BTreeMap<String, String>>,
    paths: &[String],
) -> Vec<Issue> {
    let error = |message: String| Issue {
        error: true,
        message,
    };
    let Some(constitution) = constitution else {
        return answers
            .filter(|a| !a.is_empty())
            .map(|_| Issue {
                error: false,
                message: format!("the plan answers a constitution, but {FILE} is absent"),
            })
            .into_iter()
            .collect();
    };
    let known: BTreeSet<&str> = constitution
        .articles
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    let empty = BTreeMap::new();
    let given = answers.unwrap_or(&empty);
    let mut issues = vec![];
    let missing: Vec<&str> = constitution
        .covering(paths)
        .filter(|a| !given.contains_key(&a.id))
        .map(|a| a.id.as_str())
        .collect();
    if answers.is_none() && !missing.is_empty() {
        issues.push(error(format!(
            "missing ## {SECTION}; answer {}",
            missing.join(", ")
        )));
    } else {
        issues.extend(
            missing
                .iter()
                .map(|id| error(format!("{id}: not answered"))),
        );
    }
    for (id, raw) in given {
        if !known.contains(id.as_str()) {
            issues.push(error(format!("{id}: no such article in {FILE}")));
            continue;
        }
        match answer(raw) {
            Err(e) => issues.push(error(format!("{id}: {e}"))),
            Ok(Verdict::Exception) => issues.push(Issue {
                error: false,
                message: format!("{id}: exception — {}", note(raw)),
            }),
            Ok(_) => {}
        }
    }
    issues
}

fn note(raw: &str) -> &str {
    raw.split_once('—').map_or("", |(_, note)| note.trim())
}

/// `forge constitution`: show the articles committed at HEAD.
pub fn show(path: &std::path::Path, json: bool) -> Result<()> {
    let repo = Repo::open(path)?;
    let head = repo.rev("HEAD")?;
    let found = Constitution::at(&repo, &head)?;
    let text = match &found {
        None => format!("No {FILE} at HEAD.\n"),
        Some(c) => {
            let mut out = format!(
                "{FILE} · {} articles · SHA-256 {}\n",
                c.articles.len(),
                c.sha256
            );
            for a in &c.articles {
                out.push_str(&format!("{}: {}", a.id, a.title));
                if !a.applies.is_empty() {
                    out.push_str(&format!(" · applies to {}", a.applies.join(", ")));
                }
                out.push('\n');
            }
            out
        }
    };
    crate::session::emit(
        json,
        serde_json::json!({"file":FILE,"revision":head,"constitution":found}),
        text,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "# Constitution\n\nPreamble.\n\n## C1: Tests ship with code\n\nEvery change adds or updates a test.\n\n## C2: Docs stay current\n\n- **Applies to**: `docs/`, `README.md`\n\nUser-visible changes update the manual.\n\n```md\n## not a heading\n```\n";

    #[test]
    fn articles_parse_with_their_scope() {
        let c = Constitution::parse(RAW).unwrap();
        assert_eq!(c.articles.len(), 2);
        assert_eq!(c.articles[0].id, "C1");
        assert_eq!(c.articles[0].text, "Every change adds or updates a test.");
        assert!(c.articles[0].applies.is_empty());
        assert_eq!(c.articles[1].applies, ["docs", "README.md"]);
        assert!(c.articles[1].text.contains("## not a heading"));
        assert!(c.articles[1].covers(&["docs/usage.md".to_owned()]));
        assert!(c.articles[1].covers(&["README.md".to_owned()]));
        assert!(!c.articles[1].covers(&["docsx/a.md".to_owned()]));
        assert!(!c.articles[1].covers(&["src/main.rs".to_owned()]));
        assert_eq!(c.sha256.len(), 64);
    }

    #[test]
    fn malformed_constitutions_fail() {
        for raw in [
            "# Only a title\n",
            "## No title here\n",
            "## C1: One\n\n## c1: Two\n",
            "## C1: One\n- **Applies to**: ../x\n",
            "## C1: One\n- **Applies to**: a\n- **Applies to**: b\n",
            "## C 1: Spaces\n",
            "## C1: One\n```\nopen\n",
        ] {
            assert!(Constitution::parse(raw).is_err(), "{raw:?}");
        }
    }

    #[test]
    fn a_scope_in_a_code_block_is_only_text() {
        let raw = "## C1: Scopes\n\nWrite them so:\n\n```md\n- **Applies to**: `docs`\n```\n";
        let c = Constitution::parse(raw).unwrap();
        assert!(c.articles[0].applies.is_empty());
        assert!(c.articles[0].text.contains("- **Applies to**: `docs`"));
        // It does not compete with the real one either.
        let c = Constitution::parse(&format!("{raw}\n- **Applies to**: `src`\n")).unwrap();
        assert_eq!(c.articles[0].applies, ["src"]);
    }

    #[test]
    fn answers_need_a_verdict_and_a_reason() {
        assert_eq!(answer("complies").unwrap(), Verdict::Complies);
        assert_eq!(answer("Complies — T2 adds it").unwrap(), Verdict::Complies);
        assert_eq!(
            answer("not applicable — docs only").unwrap(),
            Verdict::NotApplicable
        );
        assert_eq!(answer("exception — spike").unwrap(), Verdict::Exception);
        assert!(answer("exception").is_err());
        assert!(answer("not applicable —  ").is_err());
        assert!(answer("maybe — later").is_err());
        // A hyphen in place of the dash is the likely cause.
        let error = answer("exception - spike").unwrap_err();
        assert!(error.contains("then \" — \" and a note"), "{error}");
    }

    #[test]
    fn plans_answer_every_applicable_article() {
        let c = Constitution::parse(RAW).unwrap();
        let src = vec!["src/lib.rs".to_owned()];
        let plan = "# Plan\n\n## Constitution check\n\n- C1: complies — T2\n\n## Tasks\n";
        let answers = section(plan).unwrap();
        assert!(review(Some(&c), answers.as_ref(), &src).is_empty());
        // C2 now applies, and stays unanswered.
        let docs = vec!["docs/usage.md".to_owned()];
        let issues = review(Some(&c), answers.as_ref(), &docs);
        assert_eq!(
            issues,
            [Issue {
                error: true,
                message: "C2: not answered".into()
            }]
        );
        let none = review(Some(&c), None, &src);
        assert_eq!(none[0].message, "missing ## Constitution check; answer C1");
        let odd =
            section("## Constitution check\n- C9: complies\n- C1: exception — spike\n").unwrap();
        let issues = review(Some(&c), odd.as_ref(), &src);
        assert_eq!(issues.len(), 2);
        assert!(
            issues
                .iter()
                .any(|i| !i.error && i.message == "C1: exception — spike")
        );
        assert!(
            issues
                .iter()
                .any(|i| i.error && i.message.starts_with("C9:"))
        );
        assert!(review(None, None, &src).is_empty());
        assert!(!review(None, odd.as_ref(), &src)[0].error);
        assert!(section("## Constitution check\nprose\n").is_err());
        assert!(section("## Constitution check\n- C1: a\n- C1: b\n").is_err());
        assert_eq!(section("## Tasks\n").unwrap(), None);
    }
}
