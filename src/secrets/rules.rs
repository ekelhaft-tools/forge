//! The built-in shapes of secrets, matched by hand without a regex engine.
//!
//! The table splits every prefix from its body, so this file matches none of
//! its own rules. Tests build their secrets at run time for the same reason.
use std::{collections::BTreeMap, ops::Range};

pub const PRIVATE_KEY: &str = "private-key";
pub const URL_PASSWORD: &str = "url-password";
pub const ASSIGNED: &str = "assigned-secret";

/// A match: its rule and where it is in the scanned text. The text itself
/// stays with the caller, so no message can print it by accident.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub rule: &'static str,
    pub at: Range<usize>,
}

#[derive(Clone, Copy)]
enum Class {
    /// `A-Z0-9`
    Upper,
    /// `0-9a-f`
    LowerHex,
    /// `0-9a-fA-F`
    Hex,
    /// `A-Za-z0-9`
    Alnum,
    /// `A-Za-z0-9-`
    Dashed,
    /// `A-Za-z0-9_`
    Word,
    /// `A-Za-z0-9_-`
    Token,
}

impl Class {
    fn has(self, c: u8) -> bool {
        match self {
            Self::Upper => c.is_ascii_uppercase() || c.is_ascii_digit(),
            Self::LowerHex => c.is_ascii_digit() || matches!(c, b'a'..=b'f'),
            Self::Hex => c.is_ascii_hexdigit(),
            Self::Alnum => c.is_ascii_alphanumeric(),
            Self::Dashed => c.is_ascii_alphanumeric() || c == b'-',
            Self::Word => c.is_ascii_alphanumeric() || c == b'_',
            Self::Token => c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'),
        }
    }
}

/// A literal, then `min` to `max` characters of a class.
struct Part {
    lead: &'static str,
    class: Class,
    min: usize,
    max: usize,
}

const fn part(lead: &'static str, class: Class, min: usize) -> Part {
    let max = usize::MAX;
    Part {
        lead,
        class,
        min,
        max,
    }
}

const fn exactly(lead: &'static str, class: Class, len: usize) -> Part {
    Part {
        lead,
        class,
        min: len,
        max: len,
    }
}

type Shape = (&'static str, &'static [Part]);

const SHAPES: &[Shape] = &[
    ("aws-access-key", &[exactly("AKIA", Class::Upper, 16)]),
    ("aws-access-key", &[exactly("ASIA", Class::Upper, 16)]),
    ("github-token", &[part("ghp_", Class::Alnum, 36)]),
    ("github-token", &[part("gho_", Class::Alnum, 36)]),
    ("github-token", &[part("ghu_", Class::Alnum, 36)]),
    ("github-token", &[part("ghs_", Class::Alnum, 36)]),
    ("github-token", &[part("ghr_", Class::Alnum, 36)]),
    // An installation token since 2026: the app's ID and a JWT.
    (
        "github-token",
        &[
            part("ghs_", Class::Alnum, 1),
            part("_eyJ", Class::Token, 10),
            part(".", Class::Token, 10),
            part(".", Class::Token, 10),
        ],
    ),
    ("github-token", &[part("github_pat_", Class::Word, 60)]),
    ("gitlab-token", &[part("glpat-", Class::Token, 20)]),
    ("slack-token", &[part("xoxa-", Class::Dashed, 20)]),
    ("slack-token", &[part("xoxb-", Class::Dashed, 20)]),
    ("slack-token", &[part("xoxe-", Class::Dashed, 20)]),
    ("slack-token", &[part("xoxp-", Class::Dashed, 20)]),
    ("slack-token", &[part("xoxr-", Class::Dashed, 20)]),
    ("slack-token", &[part("xoxs-", Class::Dashed, 20)]),
    (
        "slack-webhook",
        &[
            part("hooks.slack.com/services/T", Class::Upper, 6),
            part("/B", Class::Upper, 6),
            part("/", Class::Alnum, 16),
        ],
    ),
    ("stripe-key", &[part("sk_live_", Class::Alnum, 16)]),
    ("stripe-key", &[part("rk_live_", Class::Alnum, 16)]),
    ("anthropic-key", &[part("sk-ant-", Class::Token, 20)]),
    ("openai-key", &[part("sk-proj-", Class::Token, 20)]),
    ("openai-key", &[part("sk-svcacct-", Class::Token, 20)]),
    ("openai-key", &[part("sk-admin-", Class::Token, 20)]),
    ("google-api-key", &[part("AIza", Class::Token, 35)]),
    ("npm-token", &[part("npm_", Class::Alnum, 36)]),
    ("pypi-token", &[part("pypi-", Class::Token, 50)]),
    ("huggingface-token", &[part("hf_", Class::Alnum, 30)]),
    ("docker-token", &[part("dckr_pat_", Class::Token, 20)]),
    (
        "digitalocean-token",
        &[exactly("dop_v1_", Class::LowerHex, 64)],
    ),
    (
        "digitalocean-token",
        &[exactly("doo_v1_", Class::LowerHex, 64)],
    ),
    (
        "digitalocean-token",
        &[exactly("dor_v1_", Class::LowerHex, 64)],
    ),
    (
        "sendgrid-key",
        &[part("SG.", Class::Token, 16), part(".", Class::Token, 16)],
    ),
    ("shopify-token", &[exactly("shpat_", Class::Hex, 32)]),
    ("shopify-token", &[exactly("shpca_", Class::Hex, 32)]),
    ("shopify-token", &[exactly("shppa_", Class::Hex, 32)]),
    ("shopify-token", &[exactly("shpss_", Class::Hex, 32)]),
    ("linear-key", &[part("lin_api_", Class::Alnum, 32)]),
    ("age-key", &[part("AGE-SECRET-KEY-1", Class::Upper, 50)]),
    (
        "jwt",
        &[
            part("eyJ", Class::Token, 10),
            part(".eyJ", Class::Token, 10),
            part(".", Class::Token, 10),
        ],
    ),
];

/// Every match in `text`, in order. Overlapping matches count once, under
/// the more specific rule: a known token that is assigned to a name is no
/// `assigned-secret` as well. A private key is reported besides others,
/// because the text between its lines can have a secret of its own.
pub fn scan(text: &str) -> Vec<Hit> {
    let mut found = Found::default();
    for (rule, parts) in SHAPES {
        shaped(text, rule, parts, &mut found);
    }
    url_passwords(text, &mut found);
    assignments(text, &mut found);
    let mut hits = private_keys(text);
    hits.extend(found.0.into_iter().map(|(start, (end, rule))| Hit {
        rule,
        at: start..end,
    }));
    hits.sort_by_key(|hit| hit.at.start);
    hits
}

/// Matches that never overlap: the start of each, its end and its rule.
#[derive(Default)]
struct Found(BTreeMap<usize, (usize, &'static str)>);

impl Found {
    /// Keep a match unless an earlier rule already covers a part of it.
    fn add(&mut self, rule: &'static str, at: Range<usize>) {
        let before = self.0.range(..at.end).next_back();
        if before.is_none_or(|(_, (end, _))| *end <= at.start) {
            self.0.insert(at.start, (at.end, rule));
        }
    }
}

/// Whether a word can start at `at`: nothing, no word character or an escape
/// sequence is before it.
fn starts_word(text: &[u8], at: usize) -> bool {
    let before = &text[..at];
    before.last().is_none_or(|c| !Class::Word.has(*c)) || ends_escape(before)
}

/// Whether `text` ends with an escape sequence. Its last characters are
/// letters or digits, but belong to no word: `\n` and `\u003d` in a string
/// literal, `\b` in a pattern, `%3D` in a URL, and terminal colours, raw or
/// as a literal.
pub fn ends_escape(text: &[u8]) -> bool {
    let hex = |digits: &[u8]| digits.iter().all(u8::is_ascii_hexdigit);
    match text {
        [.., b'\\', c] if c.is_ascii_alphabetic() => true,
        [.., b'%', a, b] | [.., b'\\', b'x', a, b] if hex(&[*a, *b]) => true,
        [.., b'\\', b'u', a, b, c, d] if hex(&[*a, *b, *c, *d]) => true,
        [head @ .., b'm' | b'K'] => {
            // `ESC [ 0;31 m` sets a colour, `ESC [ K` clears a line.
            let codes = head
                .iter()
                .rev()
                .take(64)
                .take_while(|c| c.is_ascii_digit() || matches!(c, b';' | b':'))
                .count();
            [&b"\x1b["[..], b"1b[", b"1B[", b"033[", b"\\e["]
                .iter()
                .any(|start| head[..head.len() - codes].ends_with(start))
        }
        _ => false,
    }
}

/// Runs of characters that were measured before. Many starts can lie in one
/// long run, and measuring it for each of them would take quadratic time.
#[derive(Default)]
struct Runs(Vec<Range<usize>>);

impl Runs {
    /// The end of the run at `at`. A slot stands for one kind of run.
    fn end(&mut self, slot: usize, text: &[u8], at: usize, pass: impl Fn(u8) -> bool) -> usize {
        if self.0.len() <= slot {
            self.0.resize(slot + 1, 0..0);
        }
        let known = &mut self.0[slot];
        if !known.contains(&at) {
            *known = at..at + text[at..].iter().take_while(|c| pass(**c)).count();
        }
        known.end
    }
}

/// The end of `parts` when they match at `at` and no word goes on after them.
fn parts_end(text: &[u8], mut at: usize, parts: &[Part], runs: &mut Runs) -> Option<usize> {
    for (slot, part) in parts.iter().enumerate() {
        if !text[at..].starts_with(part.lead.as_bytes()) {
            return None;
        }
        at += part.lead.len();
        let end = runs.end(slot, text, at, |c| part.class.has(c));
        if !(part.min..=part.max).contains(&(end - at)) {
            return None;
        }
        at = end;
    }
    let ends = text.get(at).is_none_or(|c| !c.is_ascii_alphanumeric());
    ends.then_some(at)
}

fn shaped(text: &str, rule: &'static str, parts: &[Part], found: &mut Found) {
    let bytes = text.as_bytes();
    let mut runs = Runs::default();
    let mut done = 0;
    for (start, _) in text.match_indices(parts[0].lead) {
        if start < done || !starts_word(bytes, start) {
            continue;
        }
        if let Some(end) = parts_end(bytes, start, parts, &mut runs) {
            found.add(rule, start..end);
            done = end;
        }
    }
}

/// How far key material can be from the header or from the line before it:
/// after encryption headers, or behind the prefixes of a log.
const PEM_LINES: usize = 8;
const PEM_GAP: usize = 1024;
/// Base64 characters in a row that count as key material.
const PEM_RUN: usize = 32;

/// A private-key header followed by key material. A header alone, as in
/// documentation and parsers, is no finding.
fn private_keys(text: &str) -> Vec<Hit> {
    let bytes = text.as_bytes();
    let mut hits = vec![];
    for (start, lead) in text.match_indices("-----BEGIN ") {
        let label = start + lead.len();
        let len = bytes[label..]
            .iter()
            .take_while(|c| c.is_ascii_uppercase() || **c == b' ')
            .count();
        let body = label + len;
        let name = &text[label..body];
        if !(name.ends_with("PRIVATE KEY") || name.ends_with("PRIVATE KEY BLOCK"))
            || !bytes[body..].starts_with(b"-----")
        {
            continue;
        }
        if let Some(end) = key_end(bytes, body + 5) {
            hits.push(Hit {
                rule: PRIVATE_KEY,
                at: start..end,
            });
        }
    }
    hits
}

/// The end of the last line of key material after a header that ends at
/// `at`. Whatever stands before and between the lines does not matter. The
/// next marker ends the block, and so does text without key material.
fn key_end(text: &[u8], mut at: usize) -> Option<usize> {
    let mut end = None;
    let (mut from, mut lines) = (at, 0);
    while at < text.len() && at - from < PEM_GAP && lines < PEM_LINES {
        let run = text[at..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
            .count();
        if key_material(&text[at..at + run]) {
            at += run;
            end = Some(at);
            (from, lines) = (at, 0);
        } else if run > 0 {
            at += run;
        } else if text[at..].starts_with(b"-----") {
            break;
        } else {
            lines += usize::from(text[at] == b'\n');
            at += 1;
        }
    }
    end
}

/// Whether a run of base64 characters can be a line of a key. A digest has
/// one case only, and a path or a long identifier rarely has all three.
fn key_material(run: &[u8]) -> bool {
    run.len() >= PEM_RUN
        && run.iter().any(u8::is_ascii_uppercase)
        && run.iter().any(u8::is_ascii_lowercase)
        && run.iter().any(u8::is_ascii_digit)
}

/// `scheme://user:password@`, with a password of at least 8 characters that
/// has a letter and a digit. Placeholders like `${PASSWORD}` do not count.
fn url_passwords(text: &str, found: &mut Found) {
    let bytes = text.as_bytes();
    // No run goes past the `/` of the next URL, so each is measured once.
    let run = |at: usize, more: &[u8]| {
        let plain =
            |c: &u8| !c.is_ascii_whitespace() && !b"/@\"'<>".contains(c) && !more.contains(c);
        at + bytes[at..].iter().take_while(|c| plain(c)).count()
    };
    for (at, sep) in text.match_indices("://") {
        if !at
            .checked_sub(1)
            .is_some_and(|i| bytes[i].is_ascii_alphanumeric())
        {
            continue;
        }
        let user = run(at + sep.len(), b":");
        if bytes.get(user) != Some(&b':') {
            continue;
        }
        let password = user + 1;
        let end = run(password, b"");
        let literal = without_placeholders(&bytes[password..end]);
        if bytes.get(end) == Some(&b'@') && literal.len() >= 8 && mixed(&literal) {
            found.add(URL_PASSWORD, password..end);
        }
    }
}

/// What a template leaves of a password: nothing of `$NAME`, and the rest
/// without groups like `${NAME}`, `{name}` or `{{name}}`.
fn without_placeholders(value: &[u8]) -> Vec<u8> {
    if let [b'$', name @ ..] = value
        && name.iter().all(|c| Class::Word.has(*c))
    {
        return vec![];
    }
    let mut out = vec![];
    let mut open = None;
    for c in value {
        match (c, open) {
            (b'{', None) => {
                open = Some(out.len() - usize::from(out.last() == Some(&b'$')));
                out.push(*c);
            }
            (b'}', Some(start)) => {
                out.truncate(start);
                open = None;
            }
            _ => out.push(*c),
        }
    }
    out
}

fn mixed(value: &[u8]) -> bool {
    value.iter().any(u8::is_ascii_alphabetic) && value.iter().any(u8::is_ascii_digit)
}

/// The least entropy of an assigned secret, in bits per character.
const ENTROPY: f64 = 3.5;
/// The longest assigned value. Encoded files and images are longer.
const VALUE_LIMIT: usize = 256;
/// The longest type annotation between a name and its value.
const TYPE_LIMIT: usize = 64;

/// `name = value` where the name reads like a secret and the value looks
/// random: 16 to 256 characters with a letter, a digit and enough entropy.
fn assignments(text: &str, found: &mut Found) {
    let bytes = text.as_bytes();
    let name_char = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.');
    let mut at = 0;
    while at < bytes.len() {
        if !name_char(bytes[at]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && name_char(bytes[at]) {
            at += 1;
        }
        // A long run is no name; its end still can be one.
        let name = &bytes[start.max(at.saturating_sub(64))..at];
        if !secret_name(name) {
            continue;
        }
        if let Some(value) = assigned(bytes, at)
            && mixed(&bytes[value.clone()])
            && entropy(&bytes[value.clone()]) >= ENTROPY
        {
            found.add(ASSIGNED, value);
        }
    }
}

fn secret_name(name: &[u8]) -> bool {
    const WORDS: [&str; 7] = [
        "secret",
        "token",
        "password",
        "passwd",
        "pwd",
        "credential",
        "auth",
    ];
    // Written with `_`, `-` or as one word.
    const PAIRS: [&str; 3] = ["apikey", "accesskey", "privatekey"];
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    if WORDS.iter().any(|word| name.contains(word)) {
        return true;
    }
    let joined = name.replace(['_', '-'], "");
    PAIRS.iter().any(|word| joined.contains(word))
}

/// The value after the name that ends at `at`: a quote and a bracket that
/// close the name, `[]` or `?` as a part of its type, `=`, `:`, `:=`, `?=` or
/// `=>`, and a quote that opens the value are skipped, and so is a type
/// annotation as in `name: Type = value`.
fn assigned(text: &[u8], at: usize) -> Option<Range<usize>> {
    let closed = quote(text, at);
    let closed = match text[closed..] {
        [b']', ..] if closed > at => closed + 1,
        [b'[', b']', ..] => closed + 2,
        [b'?', b':', ..] => closed + 1,
        _ => closed,
    };
    let at = blanks(text, closed);
    let rest = &text[at..];
    let len = match rest {
        // A comparison such as `password==$1` assigns nothing.
        [b'=', b'=', ..] => return None,
        [b':' | b'?', b'=', ..] | [b'=', b'>', ..] => 2,
        [b':' | b'=', ..] => 1,
        _ => return None,
    };
    if let Some(value) = value(text, at + len) {
        return Some(value);
    }
    if len != 1 || rest[0] != b':' {
        return None;
    }
    let kind = rest[1..]
        .iter()
        .take(TYPE_LIMIT)
        .take_while(|c| c.is_ascii_alphanumeric() || b"_&<>'[], ?|.:*".contains(c))
        .count();
    if !is_type(&rest[1..=kind]) {
        return None;
    }
    let eq = at + 1 + kind;
    match text[eq..] {
        [b'=', b'=' | b'>', ..] => None,
        [b'=', ..] => value(text, eq + 1),
        _ => None,
    }
}

/// Whether text between `:` and `=` reads like a type, such as
/// `&'static str`, `dict[str, str]` or `str | None`, and not like prose.
fn is_type(text: &[u8]) -> bool {
    let mut depth = 0u32;
    let mut outer = String::new();
    for c in text {
        match c {
            b'<' | b'[' => depth += 1,
            b'>' | b']' => match depth.checked_sub(1) {
                Some(less) => depth = less,
                None => return false,
            },
            _ if depth == 0 => outer.push(char::from(*c)),
            _ => {}
        }
    }
    depth == 0
        && !outer.contains(',')
        && outer.split('|').all(|kind| {
            let mut words = kind.split_whitespace().rev();
            words.next();
            // Before the type's name there are only modifiers.
            words.all(|w| w.starts_with(['&', '*', '\'']) || matches!(w, "mut" | "const" | "dyn"))
        })
}

fn value(text: &[u8], at: usize) -> Option<Range<usize>> {
    let start = opening(text, scheme(text, blanks(text, at)));
    let len = text[start..]
        .iter()
        .take(VALUE_LIMIT + 1)
        .take_while(|c| c.is_ascii_alphanumeric() || b"+/_-=.~".contains(c))
        .count();
    (16..=VALUE_LIMIT)
        .contains(&len)
        .then(|| start..start + len)
}

/// Past the scheme of an `Authorization` header, after its opening quote.
fn scheme(text: &[u8], at: usize) -> usize {
    let start = quote(text, at);
    for name in ["Bearer ", "Basic ", "Token "] {
        let end = start + name.len();
        if text
            .get(start..end)
            .is_some_and(|w| w.eq_ignore_ascii_case(name.as_bytes()))
        {
            return blanks(text, end);
        }
    }
    at
}

/// Past the quote that opens a value, and past what a literal like `b"…"`,
/// `rb'…'` or `r#"…"#` has before it.
fn opening(text: &[u8], at: usize) -> usize {
    let letters = text[at..]
        .iter()
        .take(2)
        .take_while(|c| b"bBfFrRuU#".contains(c))
        .count();
    let end = quote(text, at + letters);
    if end > at + letters { end } else { at }
}

fn blanks(text: &[u8], at: usize) -> usize {
    at + text[at..]
        .iter()
        .take_while(|c| matches!(c, b' ' | b'\t'))
        .count()
}

/// Past one quote at `at`, which may be escaped in a string literal.
fn quote(text: &[u8], at: usize) -> usize {
    match text[at..] {
        [b'\\', b'"' | b'\'', ..] => at + 2,
        [b'"' | b'\'' | b'`', ..] => at + 1,
        _ => at,
    }
}

/// Shannon entropy in bits per character.
fn entropy(value: &[u8]) -> f64 {
    let mut counts = [0u32; 256];
    for c in value {
        counts[usize::from(*c)] += 1;
    }
    let len = value.len() as f64;
    counts
        .iter()
        .filter(|n| **n > 0)
        .map(|n| f64::from(*n) / len)
        .map(|p| -p * p.log2())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPPER: &str = "Q7W3E9R5T1Y8U2I6";
    const LOWER_HEX: &str = "7f3a9c1e5b8d2046";
    const MIXED: &str = "aB3dE5gH7jK9mN1p";

    fn body(pattern: &str, len: usize) -> String {
        pattern.chars().cycle().take(len).collect()
    }

    fn rules(text: &str) -> Vec<&'static str> {
        scan(text).iter().map(|h| h.rule).collect()
    }

    fn pattern(class: Class) -> &'static str {
        match class {
            Class::Upper => UPPER,
            Class::LowerHex | Class::Hex => LOWER_HEX,
            _ => MIXED,
        }
    }

    /// A secret of a table row, with the last part `cut` characters shorter.
    fn sample(parts: &[Part], cut: usize) -> String {
        let mut out = String::new();
        for (i, part) in parts.iter().enumerate() {
            let cut = if i + 1 == parts.len() { cut } else { 0 };
            out += part.lead;
            out += &body(pattern(part.class), part.min - cut);
        }
        out
    }

    #[test]
    fn every_shape_needs_its_length_and_its_boundary() {
        for (rule, parts) in SHAPES {
            let secret = sample(parts, 0);
            for text in [
                secret.clone(),
                format!("x: {secret}, y"),
                format!("(\"{secret}\")"),
                format!("\"one\\n{secret}\\n\""),
                format!("\u{1b}[1;31m{secret}\u{1b}[0m"),
                format!("\\u001b[31m\\u001b[K{secret}"),
                format!("\u{1b}[1;38;2;255;100;100;48;2;0;0;0m{secret}"),
                format!("\\b{secret}\\b"),
                format!("?q%3D{secret}&x\\u003d1"),
            ] {
                let hits = scan(&text);
                assert_eq!(hits.len(), 1, "{rule}");
                assert_eq!(hits[0].rule, *rule);
                assert_eq!(&text[hits[0].at.clone()], secret, "{rule}");
            }
            assert_eq!(rules(&sample(parts, 1)), [""; 0], "{rule}: too short");
            for glued in ["x", "7", "_"] {
                let text = format!("{glued}{secret}");
                assert_eq!(rules(&text), [""; 0], "{rule}: no boundary");
            }
        }
        let names: std::collections::BTreeSet<_> = SHAPES.iter().map(|s| s.0).collect();
        assert_eq!(names.len(), 19);
    }

    #[test]
    fn an_exact_length_is_not_the_start_of_a_longer_word() {
        for (rule, parts) in SHAPES.iter().filter(|s| s.1[0].max != usize::MAX) {
            for more in ["A", "a", "z"] {
                let text = format!("{}{more}", sample(parts, 0));
                assert_eq!(rules(&text), [""; 0], "{rule}");
            }
        }
    }

    /// Lengths and layouts as the providers issue them, apart from the table.
    #[test]
    fn issued_formats_are_found() {
        let of = |pattern: &str, len| body(pattern, len);
        let digits = |len| body("7301928465", len);
        let jwt = || {
            format!(
                "{}J{}.{}J{}.{}",
                "ey",
                of(MIXED, 33),
                "ey",
                of(MIXED, 300),
                of(MIXED, 86)
            )
        };
        for (rule, secret) in [
            ("aws-access-key", format!("{}IA{}", "AK", of(UPPER, 16))),
            ("github-token", format!("{}p_{}", "gh", of(MIXED, 36))),
            ("github-token", format!("{}s_{}", "gh", of(MIXED, 36))),
            ("github-token", format!("{}s_{}_{}", "gh", digits(7), jwt())),
            (
                "github-token",
                format!("{}_pat_{}_{}", "github", of(MIXED, 22), of(MIXED, 59)),
            ),
            ("gitlab-token", format!("{}pat-{}", "gl", of(MIXED, 20))),
            (
                "slack-token",
                format!("{}xb-{}-{}-{}", "xo", digits(12), digits(13), of(MIXED, 24)),
            ),
            (
                "slack-webhook",
                format!(
                    "https://hooks.{}.com/services/T{}/B{}/{}",
                    "slack",
                    of(UPPER, 10),
                    of(UPPER, 10),
                    of(MIXED, 24)
                ),
            ),
            ("stripe-key", format!("{}_live_{}", "sk", of(MIXED, 24))),
            (
                "anthropic-key",
                format!("{}-ant-api03-{}-{}AA", "sk", of(MIXED, 86), of(MIXED, 6)),
            ),
            ("openai-key", format!("{}-proj-{}", "sk", of(MIXED, 156))),
            ("google-api-key", format!("{}za{}", "AI", of(MIXED, 35))),
            ("npm-token", format!("{}m_{}", "np", of(MIXED, 36))),
            (
                "pypi-token",
                format!("{}i-AgEIcHlwaS5vcmc{}", "pyp", of(MIXED, 160)),
            ),
            ("huggingface-token", format!("{}f_{}", "h", of(MIXED, 34))),
            ("docker-token", format!("{}r_pat_{}", "dck", of(MIXED, 27))),
            (
                "digitalocean-token",
                format!("{}p_v1_{}", "do", of(LOWER_HEX, 64)),
            ),
            (
                "sendgrid-key",
                format!("{}G.{}.{}", "S", of(MIXED, 22), of(MIXED, 43)),
            ),
            (
                "shopify-token",
                format!("{}pat_{}", "sh", of(LOWER_HEX, 32)),
            ),
            ("linear-key", format!("{}n_api_{}", "li", of(MIXED, 40))),
            (
                "age-key",
                format!("AGE-{}-KEY-1{}", "SECRET", of(UPPER, 58)),
            ),
            ("jwt", jwt()),
        ] {
            assert_eq!(rules(&format!("got {secret} here")), [rule], "{rule}");
        }
        let url = format!(
            "https://x-access-token:{}s_{}_{}@host/",
            "gh",
            digits(7),
            jwt()
        );
        assert_eq!(rules(&url), ["github-token"]);
    }

    #[test]
    fn neighbouring_secrets_are_each_found() {
        let (rule, parts) = &SHAPES[2];
        let one = sample(parts, 0);
        assert_eq!(rules(&format!("{one} {one}\n{one}")), [*rule; 3]);
    }

    fn pem(label: &str, body: &str) -> String {
        format!(
            "-----{} {label}-----{body}-----{} {label}-----",
            "BEGIN", "END"
        )
    }

    #[test]
    fn a_private_key_needs_key_material() {
        let key = body(MIXED, 64);
        for label in ["PRIVATE KEY", "RSA PRIVATE KEY", "OPENSSH PRIVATE KEY"] {
            let text = pem(label, &format!("\n{key}\n{key}\n"));
            let hits = scan(&text);
            assert_eq!(hits.len(), 1, "{label}");
            assert_eq!((hits[0].rule, hits[0].at.start), (PRIVATE_KEY, 0));
            // The whole key, so two keys with one first line differ.
            assert!(text[hits[0].at.clone()].ends_with(&format!("\n{key}\n{key}")));
        }
        let encrypted = format!("\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-256-CBC,00\n\n{key}\n");
        assert_eq!(rules(&pem("RSA PRIVATE KEY", &encrypted)), [PRIVATE_KEY]);
        let literal = format!("\\n{key}\\n");
        assert_eq!(rules(&pem("PRIVATE KEY", &literal)), [PRIVATE_KEY]);
        let pgp = format!("\n\n{key}\n");
        assert_eq!(rules(&pem("PGP PRIVATE KEY BLOCK", &pgp)), [PRIVATE_KEY]);
        // Cut off before its end.
        let open = pem("PRIVATE KEY", &format!("\n{key}\n"));
        let open = open.split("-----END").next().unwrap();
        assert_eq!(rules(open), [PRIVATE_KEY]);

        // Whatever a log, a language or an encoding puts around the lines.
        for (before, after) in [
            ("web_1  | ", "\n"),
            ("2026-12-22T09:00:01Z ", "\n"),
            ("  |", "\n"),
            ("-- ", "\n"),
            ("-", "\n"),
            ("    12\t", "\r\n"),
            ("", "%0A"),
            ("", "&#10;"),
            ("", "<br>"),
            ("    \"", "\\n\" + // more\n"),
            ("\"", "\" & vbLf & "),
        ] {
            let lines = format!("{after}{before}{key}{after}{before}{key}{after}{before}");
            let text = format!("{before}{}", pem("PRIVATE KEY", &lines));
            let hits = scan(&text);
            assert_eq!(hits.len(), 1, "{before}{after}");
            assert!(text[hits[0].at.clone()].ends_with(&format!("{after}{before}{key}")));
        }
        let pgp = format!("\nVersion: 2\nComment:\n\n{key}\n");
        assert_eq!(rules(&pem("PGP PRIVATE KEY BLOCK", &pgp)), [PRIVATE_KEY]);

        let digest = body(LOWER_HEX, 40);
        let short = format!("\n{}\n", body(MIXED, PEM_RUN - 1));
        for text in [
            pem("PRIVATE KEY", &short),
            pem("PRIVATE KEY", "..."),
            pem("PUBLIC KEY", &format!("\n{key}\n")),
            format!("-----{} PRIVATE KEY", "BEGIN"),
            // Documentation that goes on after a header.
            pem("PRIVATE KEY", &format!(" starts it, see {digest}\n")),
            pem(
                "PRIVATE KEY",
                &format!("\nnote: see {digest}\nand {digest}\n"),
            ),
            pem("PRIVATE KEY", "\ncrates/server/src/tls/loader/parser.rs\n"),
            pem("PRIVATE KEY", &format!("{}{key}", "\n".repeat(PEM_LINES))),
            pem("PRIVATE KEY", &format!("{}{key}", " ".repeat(PEM_GAP))),
        ] {
            assert_eq!(rules(&text), [""; 0]);
        }
    }

    #[test]
    fn a_shortened_key_does_not_hide_what_follows() {
        let (rule, parts) = &SHAPES[2];
        let text = pem(
            "PRIVATE KEY",
            &format!(
                "\n{}\n(shortened)\ndeploy with {}\n",
                body(MIXED, 64),
                sample(parts, 0)
            ),
        );
        assert_eq!(rules(&text), [PRIVATE_KEY, *rule]);
    }

    #[test]
    fn a_url_password_needs_letters_and_digits() {
        let url = |user: &str, password: &str| format!("postgres://{user}:{password}@db/app");
        let text = url("app", "hunter2hunter2");
        let hits = scan(&text);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rule, URL_PASSWORD);
        assert_eq!(&text[hits[0].at.clone()], "hunter2hunter2");
        for password in [
            "hunter21",
            "hunter2$hunter2",
            "{hunter2hunter2",
            "hunter2}hunter2",
            "${STAGE}-hunter21",
        ] {
            assert_eq!(rules(&url("", password)), [URL_PASSWORD], "{password}");
        }
        let long = body(MIXED, 2000);
        assert_eq!(rules(&url(&long, &long)), [URL_PASSWORD]);
        for text in [
            url("app", "hunter2"),
            url("app", "password"),
            url("app", "12345678"),
            url("app", "${PASSWORD1}"),
            url("app", "$PASSWORD1"),
            url("app", "{password1}"),
            url("app", "{{password1}}"),
            url("app", "${USER_NAME1}-${PASSWORD1}"),
            url("app", "<password1>"),
            "http://localhost:8080/a@b".into(),
            "://app:hunter21@db".into(),
            "https://".into(),
        ] {
            assert_eq!(rules(&text), [""; 0], "{text}");
        }
    }

    #[test]
    fn an_assigned_secret_needs_a_name_and_a_random_value() {
        let value = body(MIXED, 16);
        for text in [
            format!("password = {value}"),
            format!("API_KEY={value}"),
            format!("\"access-key\": \"{value}\""),
            format!("my.privateKey := '{value}'"),
            format!("'client_secret' => '{value}'"),
            format!("const AUTH_TOKEN: &'static str = \"{value}\";"),
            format!("let credentials: Option<String> = `{value}`"),
            format!("{{\\\"token\\\": \\\"{value}\\\"}}"),
            format!("https://host/?access_token={value}&x=1"),
            format!("os.environ[\"API_TOKEN\"] = \"{value}\""),
            format!("API_TOKEN = b\"{value}\""),
            format!("API_TOKEN ?= {value}"),
            format!("token?: string = \"{value}\""),
            format!("char token[] = \"{value}\""),
            format!("let token = r#\"{value}\"#"),
            format!("API_TOKEN=\"$OTHER\" password={value}"),
            format!("token: dict[str, str] | None = '{value}'"),
            format!("Authorization: Bearer {value}"),
            format!("{{\"authorization\": \"basic {value}\"}}"),
        ] {
            let hits = scan(&text);
            assert_eq!(hits.len(), 1, "{text}");
            assert_eq!(hits[0].rule, ASSIGNED);
            assert_eq!(&text[hits[0].at.clone()], value);
        }
        // A digest is a finding only under a secret-like name.
        let digest = body(LOWER_HEX, 64);
        assert_eq!(rules(&format!("token = {digest}")), [ASSIGNED]);
        for text in [
            format!("sha256 = {digest}"),
            format!("revision: {digest}"),
            format!("key = {value}"),
            format!("password = {}", body(MIXED, 15)),
            format!("password = {}", body(MIXED, 257)),
            format!("password == {value}"),
            format!("password=={value}"),
            format!("if password=='{value}'"),
            format!("token: ]str[ = '{value}'"),
            format!("token: dict[str = '{value}'"),
            format!("token: str> = '{value}'"),
            format!("password {value}"),
            format!("auth: ok, sha256={digest}"),
            format!("auth: ok sha256={digest}"),
            "password = changemechangemechangeme".into(),
            "password = 1234567890123456789".into(),
            "password = xxxxxxxxxxxxxxxxxxx1".into(),
            "password = <your-password-1>".into(),
            "password = ${SECRET_NAME_1234}".into(),
            "token: Option<String>,".into(),
        ] {
            assert_eq!(rules(&text), [""; 0], "{text}");
        }
        assert_eq!(rules(&format!("token = {}", body(MIXED, 256))), [ASSIGNED]);
    }

    #[test]
    fn a_known_shape_is_not_reported_twice() {
        let (rule, parts) = &SHAPES[2];
        let text = format!("token = \"{}\"", sample(parts, 0));
        assert_eq!(rules(&text), [*rule]);
        let other = format!("{text}\ntoken = {}", body(MIXED, 20));
        assert_eq!(rules(&other), [*rule, ASSIGNED]);
        let url = format!("https://app:{}@host/", sample(parts, 0));
        assert_eq!(rules(&url), [*rule]);
    }

    #[test]
    fn repetitive_input_stays_linear() {
        for unit in [
            "sk-ant-",
            "token=",
            "://a:",
            "a.",
            "eyJ",
            "eyJ-",
            "eyJaaaaaaaaaa.eyJ-",
            "ghs_1_eyJ-",
            "://a:{",
            "-----BEGIN PRIVATE KEY-----",
            "-----BEGIN PRIVATE KEY-----a: ",
        ] {
            let text = unit.repeat(400_000 / unit.len());
            let start = std::time::Instant::now();
            scan(&text);
            // Quadratic work takes many minutes; a busy machine does not.
            assert!(start.elapsed().as_secs() < 60, "{unit}");
        }
    }
}
