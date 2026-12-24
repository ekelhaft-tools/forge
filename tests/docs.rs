//! The documents and the command line must agree. The help of the built binary
//! says which commands and flags exist; this test compares it with what the
//! manual, the guides and the skills say.
//!
//! It reads fenced blocks, code spans, the code of the site's pages and the
//! sentences of the text guides. In a sentence a wrong command shows only when
//! a flag follows, because prose such as "forge on PATH" looks the same.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// Commands that the field guide leaves out on purpose. It explains a session
/// through an agent; the manual covers the manual steps.
const GUIDE_OMITS: &[&str] = &[
    "archive",
    "claim",
    "complete",
    "dispatch",
    "gate",
    "handoff",
    "init",
    "integrate",
    "ready",
    "review",
    "session",
    "submit",
    "verify",
    "worktree",
];
/// Commands that the workflow skill leaves out on purpose: `execute` covers
/// them, or an agent has no reason to call them on its own.
const SKILL_OMITS: &[&str] = &[
    "archive",
    "claim",
    "complete",
    "gate",
    "init",
    "plugins",
    "ready",
    "review",
    "submit",
    "update",
    "verify",
    "worktree",
    "worktrees",
];
/// Commands that the manual describes by their name alone. Any other lone word
/// is no description: it can just as well be a field in the output.
const MANUAL_WORDS: &[&str] = &["constitution", "pause", "resume"];
/// Plugins that the manual and the field guide show: an invented one and
/// forge-memory.
const PLUGINS: &[&str] = &["hello", "memory"];

type Words = Vec<String>;

#[derive(Default)]
struct Entry {
    flags: BTreeSet<String>,
    /// Subcommands with their aliases.
    subcommands: BTreeSet<String>,
    /// Whether the command takes a word of its own, as in `plan [SESSION]`.
    argument: bool,
    alias: bool,
}

/// Commands by their words; the program itself has none.
struct Cli(BTreeMap<Words, Entry>);

impl Cli {
    fn read(help: &dyn Fn(&[String]) -> String) -> Self {
        let mut cli = Self(BTreeMap::new());
        cli.walk(help, vec![], false);
        cli
    }

    fn walk(&mut self, help: &dyn Fn(&[String]) -> String, path: Words, alias: bool) {
        let mut entry = Entry {
            alias,
            ..Entry::default()
        };
        let mut section = "";
        let mut children = vec![];
        let text = help(&path);
        for line in text.lines() {
            let item = line.trim_start();
            let indent = line.len() - item.len();
            if indent == 0 && !item.is_empty() {
                section = item;
                if item.starts_with("Usage:") {
                    let mut words = item.split_whitespace().skip(2 + path.len());
                    entry.argument =
                        words.any(|w| !matches!(w, "[OPTIONS]" | "[COMMAND]" | "<COMMAND>"));
                }
            } else if section == "Commands:" && indent == 2 {
                let name = item.split_whitespace().next().unwrap();
                if name == "help" {
                    continue;
                }
                children.push((name.to_owned(), false));
                for alias in aliases(item) {
                    children.push((alias, true));
                }
            } else if section == "Options:" && item.starts_with('-') && indent <= 6 {
                let words = item.split_whitespace().take(2);
                let flag = words.map(|w| w.trim_end_matches(','));
                entry
                    .flags
                    .extend(flag.filter(|w| w.starts_with("--")).map(str::to_owned));
            }
        }
        for (name, other) in children {
            entry.subcommands.insert(name.clone());
            let child = path.iter().cloned().chain([name]).collect();
            self.walk(help, child, alias || other);
        }
        self.0.insert(path, entry);
    }

    fn top_level(&self) -> impl Iterator<Item = &String> {
        self.commands().filter(|p| p.len() == 1).map(|p| &p[0])
    }

    /// Every command under its own name.
    fn commands(&self) -> impl Iterator<Item = &Words> {
        let own = self.0.iter().filter(|(p, e)| !p.is_empty() && !e.alias);
        own.map(|(path, _)| path)
    }

    fn accepts(&self, path: &Words, flag: &str) -> bool {
        self.0[path].flags.contains(flag) || self.0[&vec![]].flags.contains(flag)
    }

    /// The commands that `words` name, several for `task add|update`, and what
    /// is wrong with the call.
    fn resolve(&self, words: &[String]) -> (Vec<Words>, Vec<String>) {
        let mut paths = vec![vec![]];
        let mut problems = vec![];
        let mut descend = true;
        let mut words = words.iter().peekable();
        while let Some(word) = words.next() {
            if word == "--" {
                break;
            }
            if word.starts_with('-') {
                for flag in word.split('|').filter(|flag| flag.starts_with("--")) {
                    let flag = flag.split('=').next().unwrap();
                    if !paths.iter().any(|p| self.accepts(p, flag)) {
                        problems.push(format!("no flag {flag}"));
                    }
                }
                match word.as_str() {
                    "-C" => drop(words.next()),
                    // FORGE answers these and ignores the rest.
                    "--help" | "--version" => break,
                    _ => {}
                }
                continue;
            }
            if !descend {
                continue;
            }
            let last = words.peek().is_none_or(|next| next.starts_with('-'));
            let entry = &self.0[&paths[0]];
            let mut next = vec![];
            for name in word.split('|') {
                let known = paths
                    .iter()
                    .filter(|path| self.0[*path].subcommands.contains(name));
                let before = next.len();
                next.extend(known.map(|path| [path.as_slice(), &[name.into()]].concat()));
                // `plan demo` names a session; in `plan shwo demo` the word
                // before the session can only be a subcommand.
                let argument = entry.argument && (last || placeholder(name));
                if next.len() > before || entry.subcommands.is_empty() || argument {
                    continue;
                }
                let first = paths[0].is_empty();
                if placeholder(name) || first && (name == "help" || PLUGINS.contains(&name)) {
                    return (vec![], problems);
                }
                problems.push(format!("no command {name}"));
            }
            if !problems.is_empty() {
                break;
            }
            descend = !next.is_empty();
            if descend {
                paths = next;
            }
        }
        (paths, problems)
    }
}

/// `[alias: delete]` or `[aliases: a, b]` at the end of a help line.
fn aliases(item: &str) -> Vec<String> {
    let list = item
        .rsplit_once("[alias")
        .and_then(|(_, rest)| rest.trim_end().strip_suffix(']')?.split_once(": "));
    let names = list.map(|(_, names)| names.split(", ").map(str::to_owned).collect());
    names.unwrap_or_default()
}

/// SESSION, `<id>`, `{{VERSION}}`, `$(…)` and the like stand for something else.
fn placeholder(word: &str) -> bool {
    word.contains(['<', '{', '$', '[', '…'])
        || word == "..."
        || !word.contains(|c: char| c.is_ascii_lowercase())
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Lines of commands and their output.
    Block,
    /// A piece of code inside a sentence.
    Span,
    /// A sentence that contains calls without marking them.
    Prose,
}

struct Code {
    kind: Kind,
    line: usize,
    text: String,
}

/// The words after `forge`, `$F` or `$FORGE_BIN`.
struct Call {
    line: usize,
    words: Words,
}

struct Document {
    name: String,
    code: Vec<Code>,
}

impl Document {
    fn new(name: &str, text: &str) -> Self {
        let guide = name.ends_with(".txt");
        let mut code = if guide {
            vec![]
        } else if name.ends_with(".html") {
            html(text)
        } else {
            markdown(text)
        };
        // The command files are Markdown, but most of their calls are unmarked.
        if guide || name.starts_with(".opencode/commands/") {
            code.push(Code {
                kind: Kind::Prose,
                line: 1,
                text: text.into(),
            });
        }
        Self {
            name: name.into(),
            code,
        }
    }

    fn calls(&self, cli: &Cli) -> Vec<Call> {
        let known = |words: &Words| cli.0[&vec![]].subcommands.contains(&words[0]);
        let flagged = |words: &Words| words.iter().any(|w| w.starts_with("--"));
        let mut calls = vec![];
        for code in &self.code {
            let text = match code.kind {
                Kind::Span => code.text.replace('\n', " "),
                _ => code.text.clone(),
            };
            let prose = code.kind == Kind::Prose;
            for (line, text) in lines(&text, code.line) {
                for part in commands(&text, prose) {
                    let mut found = arguments(&part, prose);
                    if prose {
                        found.retain(flagged);
                    }
                    // A sentence can leave the program out: `diff SESSION --json`.
                    if code.kind == Kind::Span && found.is_empty() && !part.is_empty() {
                        let words = part.iter().map(|w| clean(w)).collect();
                        if known(&words) && flagged(&words) {
                            found.push(words);
                        }
                    }
                    calls.extend(found.into_iter().map(|words| Call { line, words }));
                }
            }
        }
        calls
    }

    /// Every command the document names: in a call, with an argument as in
    /// `plan SESSION` or as an entry such as `/forge-plan`.
    fn named(&self, cli: &Cli) -> BTreeSet<Words> {
        let spans = self.code.iter().filter(|code| code.kind == Kind::Span);
        let spans = spans.filter_map(|code| {
            let text = code.text.trim_start_matches(['/', '$']);
            let entry = text.strip_prefix("forge-");
            let words: Vec<_> = entry.unwrap_or(text).split_whitespace().collect();
            // `status: waiting` is output and `tests = ["T2"]` a setting.
            let command = words.len() > 1 && clean(words[0]) == words[0] && words[1] != "=";
            let command = entry.is_some() || command;
            command.then(|| words.into_iter().map(clean).collect())
        });
        let calls = self.calls(cli).into_iter().map(|call| call.words);
        let mut named = BTreeSet::new();
        for words in calls.chain(spans) {
            for path in cli.resolve(&words).0 {
                for end in 1..=path.len() {
                    named.insert(path[..end].to_vec());
                }
            }
        }
        named
    }

    fn names_flag(&self, flag: &str) -> bool {
        self.code.iter().any(|code| {
            code.text.match_indices(flag).any(|(at, _)| {
                let rest = &code.text[at + flag.len()..];
                !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-')
            })
        })
    }
}

fn markdown(text: &str) -> Vec<Code> {
    let mut code = vec![];
    let mut fenced = false;
    let mut part = String::new();
    let mut start = 1;
    for (number, line) in (1..).zip(text.lines()) {
        let fence = line.trim_start().starts_with("```");
        if !fence && (fenced || !line.trim().is_empty()) {
            part.push_str(line);
            part.push('\n');
            continue;
        }
        let text = std::mem::take(&mut part);
        if fenced {
            code.push(Code {
                kind: Kind::Block,
                line: start,
                text,
            });
        } else {
            spans(&text, start, &mut code);
        }
        fenced ^= fence;
        start = number + 1;
    }
    spans(&part, start, &mut code);
    code
}

/// Every second piece of a paragraph between backticks is code.
fn spans(paragraph: &str, mut line: usize, code: &mut Vec<Code>) {
    for (index, piece) in paragraph.split('`').enumerate() {
        if index % 2 == 1 {
            code.push(Code {
                kind: Kind::Span,
                line,
                // Tables escape the bar of `add|update`.
                text: piece.replace("\\|", "|"),
            });
        }
        line += piece.matches('\n').count();
    }
}

/// The marks of code in the site's pages. The bar above a block can hold the
/// call whose output the block shows.
const HTML_CODE: [(&str, &str); 3] = [
    ("<code", "</code>"),
    ("<pre", "</pre>"),
    ("<div class=\"code-bar\"", "</div>"),
];

fn html(text: &str) -> Vec<Code> {
    let mut code = vec![];
    let mut from = 0;
    while let Some((at, open, close)) = HTML_CODE
        .iter()
        .filter_map(|(open, close)| Some((from + text[from..].find(open)?, *open, *close)))
        .min()
    {
        let Some(length) = text[at..].find(close) else {
            break;
        };
        let bar = open.starts_with("<div");
        let mut body = String::new();
        let mut tag = false;
        for c in text[at..at + length].chars() {
            match c {
                '<' => tag = true,
                '>' if tag => {
                    tag = false;
                    // The parts of a bar stand apart, colours in a block do not.
                    if bar {
                        body.push(' ');
                    }
                }
                _ if !tag => body.push(c),
                _ => {}
            }
        }
        for (entity, c) in [
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&quot;", "\""),
            ("&#39;", "'"),
            ("&nbsp;", " "),
            ("&amp;", "&"),
        ] {
            body = body.replace(entity, c);
        }
        code.push(Code {
            kind: if open == "<code" {
                Kind::Span
            } else {
                Kind::Block
            },
            line: 1 + text[..at].matches('\n').count(),
            text: body,
        });
        from = at + length + close.len();
    }
    code
}

/// Numbered lines; a backslash at the end takes in the next one.
fn lines(text: &str, first: usize) -> Vec<(usize, String)> {
    let mut lines: Vec<(usize, String)> = vec![];
    let mut open = false;
    for (number, line) in (first..).zip(text.lines()) {
        let part = line.strip_suffix('\\');
        match lines.last_mut() {
            Some((_, last)) if open => {
                last.push(' ');
                last.push_str(part.unwrap_or(line));
            }
            _ => lines.push((number, part.unwrap_or(line).into())),
        }
        open = part.is_some();
    }
    lines
}

/// Split a line into simple commands, without a trailing comment.
fn commands(line: &str, prose: bool) -> Vec<Words> {
    let mut parts = vec![vec![]];
    for word in line.split_whitespace() {
        if !prose && word.starts_with('#') {
            break;
        }
        // `> FILE` and `2>&1` are no words of the call either.
        let redirect = word.trim_start_matches(|c: char| c.is_ascii_digit());
        let redirect = redirect.starts_with('>') || word == "<";
        if redirect || matches!(word, "|" | "||" | "&&" | "&" | ";") {
            parts.push(vec![]);
            continue;
        }
        let inner = match word.rsplit_once("$(") {
            Some((_, inner)) => {
                parts.push(vec![]);
                inner
            }
            None => word,
        };
        parts.last_mut().unwrap().push(inner.to_owned());
        if word.ends_with(';') {
            parts.push(vec![]);
        }
    }
    parts
}

/// The arguments of the calls to FORGE in one command. In prose a call can start
/// anywhere and ends with the next punctuation.
fn arguments(words: &[String], prose: bool) -> Vec<Words> {
    let program = |w: &String| {
        let w = w.trim_start_matches(['"', '`', '(']).trim_end_matches('"');
        matches!(w, "forge" | "$F" | "$FORGE_BIN") || w.ends_with("/forge")
    };
    let lead = |w: &&String| w.contains('=') || matches!(w.as_str(), "$" | "!" | "(");
    let first = words.iter().take_while(lead).count();
    let mut calls = vec![];
    for at in 0..words.len() {
        if !program(&words[at]) || (!prose && at != first) {
            continue;
        }
        let mut call = vec![];
        for word in &words[at + 1..] {
            if prose && program(word) {
                break;
            }
            call.push(clean(word));
            if prose && word != "..." && word.ends_with(['.', ',', ';', ':', ')', '`']) {
                break;
            }
        }
        call.retain(|w| !w.is_empty());
        if !call.is_empty() {
            calls.push(call);
        }
    }
    calls
}

/// A word without quotes, brackets for optional parts and punctuation.
fn clean(word: &str) -> String {
    const MARKS: [char; 8] = ['"', '\'', '`', '(', ')', ',', ';', ':'];
    if word == "..." {
        return word.into();
    }
    let word = word.trim_start_matches(MARKS);
    let word = word.trim_end_matches(|c| c == '.' || MARKS.contains(&c));
    match word.strip_prefix("[--") {
        Some(flag) => format!("--{}", flag.trim_end_matches(']')),
        None => word.into(),
    }
}

/// The manual describes every command and every flag. `words` lists the
/// commands that it describes by their name alone.
fn missing(cli: &Cli, manual: &Document, words: &[&str]) -> Vec<String> {
    let named = manual.named(cli);
    let mut problems = outdated(cli, words, "MANUAL_WORDS");
    for path in cli.commands() {
        let command = path.join(" ");
        let alone = words.contains(&command.as_str())
            && manual.code.iter().any(|code| code.text == command);
        if !named.contains(path) && !alone {
            problems.push(format!("{}: describe `{command}`", manual.name));
        }
        for flag in &cli.0[path].flags {
            if flag != "--help" && flag != "--version" && !manual.names_flag(flag) {
                problems.push(format!("{}: describe {flag} of `{command}`", manual.name));
            }
        }
    }
    problems
}

/// Every call in a document works with this command line.
fn wrong(cli: &Cli, document: &Document) -> Vec<String> {
    let mut problems = vec![];
    for Call { line, words } in document.calls(cli) {
        for problem in cli.resolve(&words).1 {
            let (name, call) = (&document.name, words.join(" "));
            let message = format!("{name}:{line}: there is {problem}; correct `forge {call}`");
            // A command file is read as Markdown and as prose.
            if !problems.contains(&message) {
                problems.push(message);
            }
        }
    }
    problems
}

/// A document names every top-level command or leaves it out on purpose.
fn unlisted(cli: &Cli, document: &Document, omits: &[&str], list: &str) -> Vec<String> {
    let named = document.named(cli);
    let name = &document.name;
    let mut problems = outdated(cli, omits, list);
    for command in cli.top_level() {
        if !named.contains(&vec![command.clone()]) && !omits.contains(&command.as_str()) {
            problems.push(format!(
                "{name}: describe `{command}` or add it to {list} in tests/docs.rs"
            ));
        }
    }
    problems
}

/// A list in this file names only commands that exist.
fn outdated(cli: &Cli, words: &[&str], list: &str) -> Vec<String> {
    let gone = words.iter().filter(|w| !cli.top_level().any(|c| c == *w));
    gone.map(|w| format!("tests/docs.rs: there is no command {w}; remove it from {list}"))
        .collect()
}

#[test]
fn documents_and_command_line_agree() {
    let home = tempfile::tempdir().unwrap();
    let cli = Cli::read(&|path| {
        let out = Command::new(env!("CARGO_BIN_EXE_forge"))
            .current_dir(home.path())
            .env("HOME", home.path())
            .env_remove("CLICOLOR_FORCE")
            .args(path)
            .arg("--help")
            .output()
            .unwrap();
        assert!(out.status.success(), "forge {path:?} --help");
        String::from_utf8(out.stdout).unwrap()
    });
    // Asked at run time: with a shared target directory the path known at
    // compile time can belong to another checkout.
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let read = |name: &str| Document::new(name, &fs::read_to_string(root.join(name)).unwrap());
    let manual = read("docs/usage.md");
    let guide = read("site/docs/index.html");
    let skill = read("adapters/forge-workflow.md");
    let mut problems = missing(&cli, &manual, MANUAL_WORDS);
    problems.extend(unlisted(&cli, &guide, GUIDE_OMITS, "GUIDE_OMITS"));
    problems.extend(unlisted(&cli, &skill, SKILL_OMITS, "SKILL_OMITS"));
    let mut documents = vec![manual, guide, skill];
    for name in [
        "README.md",
        "docs/release.md",
        "adapters/forge-tickets.md",
        "site/index.html",
        "site/ai-install.txt",
        "site/update.txt",
    ] {
        documents.push(read(name));
    }
    for entry in fs::read_dir(root.join(".opencode/commands")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.ends_with(".md") {
            documents.push(read(&format!(".opencode/commands/{name}")));
        }
    }
    // The source archive of a release leaves the agent setup out.
    if root.join("AGENTS.md").exists() {
        documents.push(read("AGENTS.md"));
    }
    for document in &documents {
        problems.extend(wrong(&cli, document));
    }
    assert!(problems.is_empty(), "\n{}\n", problems.join("\n"));
}

/// A small command line in the format of the real help. `note` needs a
/// subcommand, `draft` takes a name or a subcommand.
fn invented() -> Cli {
    Cli::read(&|path| {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let text = match path[..] {
            [] => {
                "Usage: forge [OPTIONS] <COMMAND>\n\nCommands:\n  \
                 note   Manage notes [alias: memo]\n  \
                 draft  Publish a draft\n  \
                 list   Show all\n  \
                 help   Print this message\n\nOptions:\n  \
                 -C <DIRECTORY>  Run there\n      \
                 --json          Emit JSON\n  \
                 -h, --help      Print help\n  \
                 -V, --version   Print version\n"
            }
            ["note" | "memo"] => {
                "Usage: forge note [OPTIONS]\n       forge note <COMMAND>\n\nCommands:\n  \
                 add     Add a note\n  \
                 remove  Remove a note [aliases: delete, drop]\n\nOptions:\n  \
                 -h, --help  Print help\n"
            }
            [_, "add"] => {
                "Usage: forge note add [OPTIONS] <TEXT>\n\nOptions:\n      \
                 --tag <TAG>  Label it\n                   \
                 --not-a-flag in a description\n"
            }
            ["draft"] => {
                "Usage: forge draft [OPTIONS] [NAME]\n       forge draft <COMMAND>\n\n\
                 Commands:\n  show  Show it\n"
            }
            ["draft", _] => "Usage: forge draft show <NAME>\n",
            ["list"] => "Usage: forge list [NAME]\n\nOptions:\n      --all  Show all\n",
            _ => "Usage: forge note remove <TEXT>\n",
        };
        text.to_owned()
    })
}

const MANUAL: &str = "\
Use `note add` and `list`.

```sh
\"$F\" note add demo \\
  --tag blue   # forge nonsense in a comment
\"$F\" -C ../other list --all --json
```

`forge note add|remove TEXT` needs a text, `draft show NAME` a name.
";

const NONE: [&str; 0] = [];

fn problems(name: &str, text: &str) -> Vec<String> {
    wrong(&invented(), &Document::new(name, text))
}

fn gaps(manual: &str, words: &[&str]) -> Vec<String> {
    missing(&invented(), &Document::new("manual.md", manual), words)
}

#[test]
fn a_complete_manual_passes() {
    assert_eq!(gaps(MANUAL, &[]), NONE);
    assert_eq!(problems("manual.md", MANUAL), NONE);
}

#[test]
fn a_command_or_flag_the_manual_leaves_out_fails() {
    for (text, other, gap) in [
        ("|remove", "", "`note remove`"),
        ("--tag blue", "", "--tag of `note add`"),
        // A longer flag does not stand in for a shorter one.
        ("--all", "--all-of-them", "--all of `list`"),
        // A lone word or a line of output can be about anything.
        ("draft show NAME", "show", "`draft`"),
        ("draft show NAME", "draft: show", "`draft`"),
        ("draft show NAME", "draft = 1", "`draft`"),
    ] {
        let found = gaps(&MANUAL.replace(text, other), &[]);
        assert_eq!(found[0], format!("manual.md: describe {gap}"), "{found:?}");
    }
    let alone = "Use `note add TEXT --tag TAG`, `note remove TEXT`, `draft show NAME`, \
                 `list` and `--all`, `--json`.";
    assert_eq!(gaps(alone, &[]), ["manual.md: describe `list`"]);
    assert_eq!(gaps(alone, &["list"]), NONE);
}

#[test]
fn a_call_that_does_not_work_fails() {
    for (call, problem) in [
        ("forge lost", "no command lost"),
        ("forge note lose TEXT", "no command lose"),
        ("forge note add|lose TEXT", "no command lose"),
        ("forge draft shwo NAME", "no command shwo"),
        ("forge list --lost", "no flag --lost"),
        ("forge list --tag blue", "no flag --tag"),
        ("forge list [--json|--lost]", "no flag --lost"),
        ("bin/forge list --lost", "no flag --lost"),
        ("\"$FORGE_BIN\" list --lost=1", "no flag --lost"),
        ("X=\"$(forge lost)\"", "no command lost"),
    ] {
        let page = format!("\n<pre>ls | <b>{}</b></pre>", call.replace('"', "&quot;"));
        for (name, text) in [
            ("a.md", format!("One.\n\nRun\n`{call}`.")),
            ("a.md", format!("```sh\nls \\\n  -l\n\n{call}\n```")),
            (".opencode/commands/a.md", format!("\n\n\nRun `{call}`.")),
            ("a.html", page),
        ] {
            let found = problems(name, &text);
            let line = 1 + text[..text.find(call).unwrap_or(1)].matches('\n').count();
            let start = format!("{name}:{line}: there is {problem}; correct `forge ");
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            assert!(found[0].starts_with(&start), "{start}: {found:?}");
        }
    }
    // A sentence may leave the program out or break the line.
    assert_eq!(problems("a.md", "Try `list NAME --lost`.").len(), 1);
    let wrapped = "Try `forge list NAME\n--lost` first.";
    assert_eq!(problems(".opencode/commands/a.md", wrapped).len(), 1);
    // The text guides mark nothing.
    for text in [
        "then use forge list --lost to",
        "Run forge list --json or forge list --lost.",
        "Use bin/forge note add TEXT --all. Read it.",
    ] {
        assert_eq!(problems("a.txt", text).len(), 1, "{text}");
    }
}

#[test]
fn aliases_placeholders_and_prose_pass() {
    for text in [
        "`forge memo add TEXT --tag blue`",
        "`forge note drop TEXT`",
        "| `forge note add\\|remove TEXT` |",
        "`forge draft`, `forge draft NAME`, `forge draft demo --json` and `forge draft show a`",
        "`forge COMMAND --help`, `forge …`, `forge help note` and `forge note <command>`",
        "`forge hello a --b`",
        "`forge list note --json`, `forge list -- --lost` and `forge list [--all|--json]`",
        "`lost --lost` is another program",
        "`forge draft demo > a.json`, `forge draft demo 2>&1 | tee log` and `forge note 2>/dev/null`",
        "```sh\ngit switch forge\nother --lost  # forge lost\n```",
        "Without code marks forge lost --lost is prose.",
    ] {
        assert_eq!(problems("a.md", text), NONE, "{text}");
    }
    for text in [
        "Put forge on PATH; run forge list. Repeat with --lost.",
        "If forge is on PATH, add --lost.",
        "Use forge list NAME --all, then pass --lost.",
        "Compare forge --version with the tag.",
        "forge: a message",
        "Use forge draft to publish it. forge note keeps the rest.",
    ] {
        assert_eq!(problems("a.txt", text), NONE, "{text}");
    }
}

#[test]
fn a_command_is_described_or_left_out_on_purpose() {
    let cli = invented();
    let check = |text: &str, omits: &[&str]| {
        unlisted(&cli, &Document::new("guide.html", text), omits, "OMITS")
    };
    let all = "<code>/forge-list</code> <code>draft NAME</code>\
               <div class=\"code-bar\"><span>forge note</span></div>";
    assert_eq!(check(all, &[]), NONE);
    assert_eq!(check(all, &["list"]), NONE);
    let gap = "guide.html: describe `list` or add it to OMITS in tests/docs.rs";
    let without = all.replace("/forge-list", "list");
    assert_eq!(check(&without, &[]), [gap]);
    assert_eq!(check(&without, &["list"]), NONE);
    // An alias is no command of its own, so a list cannot name it.
    for word in ["lost", "memo"] {
        let gone = format!("tests/docs.rs: there is no command {word}; remove it from OMITS");
        assert_eq!(check(all, &[word]), [gone]);
    }
}
