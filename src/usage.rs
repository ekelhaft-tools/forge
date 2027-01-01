//! Token usage that a harness may report with its reply. FORGE never
//! estimates usage: an absent member means "not reported", never zero.
use crate::{Result, git, model, session};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

/// Largest accepted count for one token kind in one report. Sums over the
/// event limit of a session stay far below `u64::MAX`.
pub const TOKEN_LIMIT: u64 = 1_000_000_000_000;
/// Fixed-point scale of cost amounts: nine fractional digits.
pub const NANOS: u128 = 1_000_000_000;

/// Token counts by kind and an optional cost, each member as reported.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}

/// A cost figure as the harness reported it. The amount stays a decimal
/// string so that no binary floating point enters a hashed record.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cost {
    pub amount: String,
    pub currency: String,
}

impl Usage {
    /// Input, output, cache read and cache write, in this order.
    pub fn tokens(&self) -> [Option<u64>; 4] {
        [
            self.input_tokens,
            self.output_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ]
    }
}

/// Parse a nonnegative decimal with at most nine integer and nine
/// fractional digits, without sign or exponent, into nano units.
pub fn amount(raw: &str) -> Result<u128> {
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty()
        || whole.len() > 9
        || fraction.len() > 9
        || (raw.contains('.') && fraction.is_empty())
        || !digits(whole)
        || !digits(fraction)
    {
        return Err(format!(
            "expected a decimal amount such as 0.42, found {raw:?}"
        ));
    }
    let parse = |s: &str| s.parse::<u128>().map_err(|e| e.to_string());
    Ok(parse(whole)? * NANOS + parse(&format!("{fraction:0<9}"))?)
}

/// Three ASCII capital letters, such as `USD` or `EUR`.
pub fn currency(code: &str) -> Result<()> {
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(format!(
            "expected a three-letter currency code, found {code:?}"
        ));
    }
    Ok(())
}

/// The one check for a reported model and usage, shared by replies and
/// replay so that a recorded event always passes it again.
pub fn check(model: Option<&str>, usage: Option<&Usage>) -> Result<()> {
    if let Some(name) = model {
        model::text(name)?;
        if name.trim() != name {
            return Err("model must not start or end with whitespace".into());
        }
    }
    let Some(usage) = usage else {
        return Ok(());
    };
    let tokens = usage.tokens();
    if tokens.iter().all(Option::is_none) && usage.cost.is_none() {
        return Err("usage must report at least one member".into());
    }
    if tokens.iter().flatten().any(|n| *n > TOKEN_LIMIT) {
        return Err(format!("token counts are limited to {TOKEN_LIMIT}"));
    }
    if let Some(cost) = &usage.cost {
        amount(&cost.amount)?;
        currency(&cost.currency)?;
    }
    Ok(())
}

/// Token kinds in report order: JSON key and text label.
const KINDS: [(&str, &str); 4] = [
    ("input", "input"),
    ("output", "output"),
    ("cache_read", "cache read"),
    ("cache_write", "cache write"),
];
/// Entries per ranked list; the rest is counted in `omitted`.
const LIST: usize = 5;
/// Models listed at most, by number of replies; the rest is counted.
const MODELS: usize = 20;

/// What a work event was for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Work {
    Implement,
    Review,
    Verify,
    Split,
    Handoff,
}

/// The outcome a work event has for the submission it concerns.
#[derive(Clone, Copy, PartialEq)]
pub enum Verdict {
    None,
    Approved,
    Changes,
    Failed,
}

/// One work event as replay sees it, before it is added to the ledger.
pub struct Observed {
    pub task: Option<String>,
    pub work: Work,
    pub verdict: Verdict,
    pub model: Option<String>,
    pub usage: Option<Usage>,
}

#[derive(Clone)]
struct Record {
    task: Option<String>,
    work: Work,
    attempt: usize,
    /// For an implementation reply: its submission in `Ledger::attempts`.
    submission: Option<usize>,
    model: Option<String>,
    usage: Option<Usage>,
}

/// One submission of a task and what happened to it.
#[derive(Clone)]
struct Attempt {
    model: Option<String>,
    reviewed: bool,
    first_pass: bool,
    changes: usize,
    failed: usize,
    completed: bool,
}

/// Every work event of one session in replay order, with the outcome of
/// each submission. Built by replay; nothing is stored outside Git.
#[derive(Clone, Default)]
pub struct Ledger {
    records: Vec<Record>,
    attempts: Vec<Attempt>,
    /// Each task's current submission, as an index into `attempts`.
    active: BTreeMap<String, usize>,
    /// Submissions per task. A released claim does not reset the count.
    counts: BTreeMap<String, usize>,
}

impl Ledger {
    pub fn observe(&mut self, seen: Observed) {
        let mut submission = None;
        if seen.work == Work::Implement
            && let Some(task) = &seen.task
        {
            submission = Some(self.attempts.len());
            *self.counts.entry(task.clone()).or_default() += 1;
            self.active.insert(task.clone(), self.attempts.len());
            self.attempts.push(Attempt {
                model: seen.model.clone(),
                reviewed: false,
                first_pass: false,
                changes: 0,
                failed: 0,
                completed: false,
            });
        }
        let task = seen.task;
        if let Some(attempt) = self.current(task.as_deref()) {
            if matches!(seen.verdict, Verdict::Approved | Verdict::Changes) && !attempt.reviewed {
                attempt.reviewed = true;
                attempt.first_pass = seen.verdict == Verdict::Approved;
            }
            attempt.changes += usize::from(seen.verdict == Verdict::Changes);
            attempt.failed += usize::from(seen.verdict == Verdict::Failed);
        }
        let attempt = task
            .as_ref()
            .and_then(|t| self.counts.get(t))
            .copied()
            .unwrap_or(0);
        self.records.push(Record {
            task,
            work: seen.work,
            attempt,
            submission,
            model: seen.model,
            usage: seen.usage,
        });
    }

    /// The task's current submission was integrated.
    pub fn completed(&mut self, task: &str) {
        if let Some(attempt) = self.current(Some(task)) {
            attempt.completed = true;
        }
    }

    fn current(&mut self, task: Option<&str>) -> Option<&mut Attempt> {
        let index = *self.active.get(task?)?;
        self.attempts.get_mut(index)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PriceFile {
    currency: String,
    #[serde(default)]
    models: BTreeMap<String, RateFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RateFile {
    input: Option<String>,
    output: Option<String>,
    cache_read: Option<String>,
    cache_write: Option<String>,
}

/// A user-maintained local price list: per model and token kind, the price
/// of one million tokens. FORGE ships no prices and fetches none.
pub struct Prices {
    currency: String,
    models: BTreeMap<String, [Option<u128>; 4]>,
}

impl Prices {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = session::read(path, git::PLAN_LIMIT)?;
        let file: PriceFile = toml::from_str(&raw).map_err(|e| format!("price file: {e}"))?;
        currency(&file.currency).map_err(|e| format!("price file: {e}"))?;
        let mut models = BTreeMap::new();
        for (name, rates) in file.models {
            model::text(&name).map_err(|e| format!("price file: model {name:?}: {e}"))?;
            let rate = |kind: &str, value: Option<String>| {
                value
                    .as_deref()
                    .map(amount)
                    .transpose()
                    .map_err(|e| format!("price file: {name}.{kind}: {e}"))
            };
            let row = [
                rate("input", rates.input)?,
                rate("output", rates.output)?,
                rate("cache_read", rates.cache_read)?,
                rate("cache_write", rates.cache_write)?,
            ];
            models.insert(name, row);
        }
        Ok(Self {
            currency: file.currency,
            models,
        })
    }

    /// Nano units for one record when its model and every token kind it used
    /// have a price: a count of 0 costs nothing. Rounded half up once per
    /// record.
    fn price(&self, model: Option<&str>, tokens: [Option<u64>; 4]) -> Option<u128> {
        let rates = self.models.get(model?)?;
        let mut total = 0u128;
        let mut any = false;
        for (count, rate) in tokens.iter().zip(rates) {
            let Some(count) = count else {
                continue;
            };
            any = true;
            if *count > 0 {
                total += (*rate)? * u128::from(*count);
            }
        }
        any.then_some((total + 500_000) / 1_000_000)
    }
}

/// A nano-unit amount as a decimal string with at least two decimals.
fn decimal(nanos: u128) -> String {
    let mut fraction = format!("{:09}", nanos % NANOS);
    while fraction.len() > 2 && fraction.ends_with('0') {
        fraction.pop();
    }
    format!("{}.{fraction}", nanos / NANOS)
}

/// Sums per currency: amount in nano units and the number of records.
type Money = BTreeMap<String, (u128, usize)>;

fn add(money: &mut Money, cost: Option<(u128, &str)>) {
    if let Some((nanos, currency)) = cost {
        let entry = money.entry(currency.to_owned()).or_default();
        entry.0 += nanos;
        entry.1 += 1;
    }
}

fn money_json(money: &Money) -> Value {
    json!(
        money
            .iter()
            .map(|(c, (n, records))| json!({"currency":c,"amount":decimal(*n),"records":records}))
            .collect::<Vec<_>>()
    )
}

/// Mean amount per record and currency.
fn mean_json(money: &Money) -> Value {
    json!(
        money
            .iter()
            .map(|(c, (n, records))| json!({"currency":c,"mean":decimal(per(*n, *records)),"records":records}))
            .collect::<Vec<_>>()
    )
}

/// A token figure as a JSON number, or as a decimal string beyond `u64`.
fn number(n: u128) -> Value {
    u64::try_from(n).map_or_else(|_| Value::String(n.to_string()), Value::from)
}

fn money_text(money: &Money) -> String {
    money
        .iter()
        .map(|(c, (n, _))| format!("{c} {}", decimal(*n)))
        .collect::<Vec<_>>()
        .join(" + ")
}

/// Per token kind: the sum over reports and the number of reports.
#[derive(Clone, Copy, Default)]
struct Tokens([(u128, usize); 4]);

impl Tokens {
    fn add(&mut self, tokens: [Option<u64>; 4]) {
        for (slot, count) in self.0.iter_mut().zip(tokens) {
            if let Some(count) = count {
                slot.0 += u128::from(count);
                slot.1 += 1;
            }
        }
    }

    fn get(&self, kind: usize) -> Option<u128> {
        let (sum, reports) = self.0[kind];
        (reports > 0).then_some(sum)
    }

    /// Each kind on its own; an unreported kind is null, never zero.
    fn json(&self) -> Value {
        let mut out = serde_json::Map::new();
        for (kind, (key, _)) in KINDS.iter().enumerate() {
            out.insert((*key).into(), json!(self.get(kind).map(number)));
        }
        Value::Object(out)
    }

    /// Each kind's sum with the number of reports behind it.
    fn json_counted(&self) -> Value {
        let mut out = serde_json::Map::new();
        for (kind, (key, _)) in KINDS.iter().enumerate() {
            let (_, reports) = self.0[kind];
            out.insert(
                (*key).into(),
                json!({"sum":self.get(kind).map(number),"reports":reports}),
            );
        }
        Value::Object(out)
    }

    /// Each kind's mean over the reports behind it; null without reports.
    fn json_mean(&self) -> Value {
        let mut out = serde_json::Map::new();
        for (kind, (key, _)) in KINDS.iter().enumerate() {
            let (sum, reports) = self.0[kind];
            let mean = if reports > 0 {
                json!({"mean":number(per(sum, reports)),"reports":reports})
            } else {
                Value::Null
            };
            out.insert((*key).into(), mean);
        }
        Value::Object(out)
    }
}

struct Row<'a> {
    session: &'a str,
    record: &'a Record,
    /// An implementation reply whose submission was completed.
    completed: bool,
    tokens: [Option<u64>; 4],
    reported: Option<(u128, &'a str)>,
    priced: Option<(u128, &'a str)>,
}

impl Row<'_> {
    /// The reported cost where present, otherwise the priced one.
    fn cost(&self) -> Option<(u128, &str)> {
        self.reported.or(self.priced)
    }

    fn key(&self) -> (&str, Option<&str>, usize, Work) {
        let r = self.record;
        (self.session, r.task.as_deref(), r.attempt, r.work)
    }

    fn json(&self) -> Value {
        let r = self.record;
        let cost =
            |c: Option<(u128, &str)>| c.map(|(n, cur)| json!({"amount":decimal(n),"currency":cur}));
        json!({"session":self.session,"task":r.task,"work":r.work,"attempt":r.attempt,
            "model":r.model,"tokens":Tokens::from_row(self.tokens).json(),
            "cost":{"reported":cost(self.reported),"priced":cost(self.priced)}})
    }
}

impl Tokens {
    fn from_row(tokens: [Option<u64>; 4]) -> Self {
        let mut out = Self::default();
        out.add(tokens);
        out
    }
}

#[derive(Default)]
struct TaskSum {
    attempts: usize,
    reviews: usize,
    verifications: usize,
    tokens: Tokens,
    work: BTreeMap<Work, Tokens>,
    reported: Money,
    priced: Money,
    cost: Money,
}

#[derive(Default)]
struct ModelSum {
    replies: usize,
    reported: usize,
    tokens: Tokens,
    cost_reported: Money,
    cost_priced: Money,
    /// Implementation replies of completed submissions only.
    completed_tokens: Tokens,
    completed_reported: Money,
    completed_priced: Money,
    submissions: usize,
    first_pass: usize,
    changes: usize,
    failed: usize,
    completed: usize,
}

/// Rank by one measure, largest first, with stable tie-breakers.
fn ranked<T, K: Ord>(mut items: Vec<(u128, K, T)>) -> (Vec<T>, usize) {
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let omitted = items.len().saturating_sub(LIST);
    (
        items.into_iter().take(LIST).map(|(_, _, t)| t).collect(),
        omitted,
    )
}

fn per(total: u128, count: usize) -> u128 {
    let count = count as u128;
    (total + count / 2) / count
}

/// Usage analytics over the ledgers of the given sessions. Token kinds are
/// never added together; every list ranks by one kind or by cost.
pub fn summarize(ledgers: &[(&str, &Ledger)], prices: Option<&Prices>) -> (Value, String) {
    let rows: Vec<Row> = ledgers
        .iter()
        .flat_map(|(session, ledger)| ledger.records.iter().map(move |r| (*session, *ledger, r)))
        .filter_map(|(session, ledger, record)| {
            let usage = record.usage.as_ref()?;
            let tokens = usage.tokens();
            let completed = record
                .submission
                .and_then(|i| ledger.attempts.get(i))
                .is_some_and(|a| a.completed);
            Some(Row {
                session,
                record,
                completed,
                tokens,
                reported: usage
                    .cost
                    .as_ref()
                    .and_then(|c| amount(&c.amount).ok().map(|n| (n, c.currency.as_str()))),
                priced: prices.and_then(|p| {
                    p.price(record.model.as_deref(), tokens)
                        .map(|n| (n, p.currency.as_str()))
                }),
            })
        })
        .collect();
    let events: usize = ledgers.iter().map(|(_, l)| l.records.len()).sum();
    if rows.is_empty() {
        return (
            json!({"events":events,"reported":0}),
            format!("Usage: not reported ({events} work events)"),
        );
    }
    let mut totals = Tokens::default();
    let (mut reported, mut priced) = (Money::new(), Money::new());
    let mut unpriced = 0;
    let (mut complete, mut whole) = (0usize, [0u128; 4]);
    for row in &rows {
        totals.add(row.tokens);
        add(&mut reported, row.reported);
        add(&mut priced, row.priced);
        unpriced += usize::from(row.priced.is_none() && row.tokens.iter().any(Option::is_some));
        if row.tokens.iter().all(Option::is_some) {
            complete += 1;
            for (slot, count) in whole.iter_mut().zip(row.tokens) {
                *slot += u128::from(count.unwrap_or(0));
            }
        }
    }
    // Rank by cost only if every reported record has one, in one currency.
    let currencies: std::collections::BTreeSet<_> =
        rows.iter().filter_map(|r| r.cost().map(|c| c.1)).collect();
    let by_cost = currencies.len() == 1 && rows.iter().all(|r| r.cost().is_some());

    let mut tasks = BTreeMap::<(&str, &str), TaskSum>::new();
    let mut models = BTreeMap::<Option<&str>, ModelSum>::new();
    for (session, ledger) in ledgers {
        for record in &ledger.records {
            let m = models.entry(record.model.as_deref()).or_default();
            m.replies += 1;
        }
        for attempt in &ledger.attempts {
            let m = models.entry(attempt.model.as_deref()).or_default();
            m.submissions += 1;
            m.first_pass += usize::from(attempt.first_pass);
            m.changes += attempt.changes;
            m.failed += attempt.failed;
            m.completed += usize::from(attempt.completed);
        }
        for (task, count) in &ledger.counts {
            tasks.entry((session, task)).or_default().attempts = *count;
        }
    }
    for row in &rows {
        let r = row.record;
        let m = models.entry(r.model.as_deref()).or_default();
        m.reported += 1;
        m.tokens.add(row.tokens);
        add(&mut m.cost_reported, row.reported);
        add(&mut m.cost_priced, row.priced);
        if r.work == Work::Implement && row.completed {
            m.completed_tokens.add(row.tokens);
            add(&mut m.completed_reported, row.reported);
            add(&mut m.completed_priced, row.priced);
        }
        if let Some(task) = &r.task {
            let t = tasks.entry((row.session, task)).or_default();
            t.tokens.add(row.tokens);
            t.work.entry(r.work).or_default().add(row.tokens);
            add(&mut t.reported, row.reported);
            add(&mut t.priced, row.priced);
            add(&mut t.cost, row.cost());
        }
    }
    for (session, ledger) in ledgers {
        for record in &ledger.records {
            if let Some(task) = &record.task {
                let t = tasks.entry((session, task)).or_default();
                t.reviews += usize::from(record.work == Work::Review);
                t.verifications += usize::from(record.work == Work::Verify);
            }
        }
    }

    let mut top = serde_json::Map::new();
    let mut leaders = serde_json::Map::new();
    let mut omitted = serde_json::Map::new();
    let mut text = vec![format!(
        "Usage: {}/{events} work events reported · {} models",
        rows.len(),
        models.keys().filter(|m| m.is_some()).count()
    )];
    let share = |kind: usize| -> Option<String> {
        let all: u128 = whole.iter().sum();
        (complete > 0 && all > 0).then(|| {
            let permille = (whole[kind] * 1000 + all / 2) / all;
            format!("{}.{}", permille / 10, permille % 10)
        })
    };
    for (kind, (key, label)) in KINDS.iter().enumerate() {
        let (sum, reports) = totals.0[kind];
        text.push(format!(
            "  {label}: {} ({reports} reports{})",
            if reports > 0 {
                sum.to_string()
            } else {
                "not reported".into()
            },
            share(kind)
                .map(|s| format!(", {s} % of {complete} complete"))
                .unwrap_or_default()
        ));
        let (records, skipped) = ranked(
            rows.iter()
                .filter_map(|r| r.tokens[kind].map(|n| (u128::from(n), r.key(), r)))
                .collect(),
        );
        top.insert(
            (*key).into(),
            json!(records.iter().map(|r| r.json()).collect::<Vec<_>>()),
        );
        let (lead, left) = ranked(
            tasks
                .iter()
                .filter_map(|(k, t)| t.tokens.get(kind).map(|n| (n, *k, (k, t))))
                .collect(),
        );
        if !lead.is_empty() {
            text.push(format!(
                "    most {label}: {}",
                lead.iter()
                    .map(|((s, t), sum)| {
                        let (n, reports) = sum.tokens.0[kind];
                        format!("{s}/{t} {n} ({reports} reports)")
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            ));
        }
        leaders.insert(
            (*key).into(),
            json!(
                lead.iter()
                    .map(|(k, t)| task_json(k, t, prices.is_some()))
                    .collect::<Vec<_>>()
            ),
        );
        omitted.insert((*key).into(), json!({"top":skipped,"tasks":left}));
    }
    if by_cost {
        let (records, skipped) = ranked(
            rows.iter()
                .filter_map(|r| r.cost().map(|(n, _)| (n, r.key(), r)))
                .collect(),
        );
        top.insert(
            "cost".into(),
            json!(records.iter().map(|r| r.json()).collect::<Vec<_>>()),
        );
        let (lead, left) = ranked(
            tasks
                .iter()
                .filter_map(|(k, t)| t.cost.values().next().map(|(n, _)| (*n, *k, (k, t))))
                .collect(),
        );
        if !lead.is_empty() {
            text.push(format!(
                "    most cost (reported, else priced): {}",
                lead.iter()
                    .map(|((s, t), sum)| format!("{s}/{t} {}", money_text(&sum.cost)))
                    .collect::<Vec<_>>()
                    .join(" · ")
            ));
        }
        leaders.insert(
            "cost".into(),
            json!(
                lead.iter()
                    .map(|(k, t)| task_json(k, t, prices.is_some()))
                    .collect::<Vec<_>>()
            ),
        );
        omitted.insert("cost".into(), json!({"top":skipped,"tasks":left}));
    }
    let mut cost = json!({"reported":money_json(&reported)});
    let mut line = format!(
        "  cost reported: {}",
        if reported.is_empty() {
            "not reported".into()
        } else {
            money_text(&reported)
        }
    );
    if prices.is_some() {
        cost["priced"] = json!({"totals":money_json(&priced),"unpriced":unpriced});
        line.push_str(&format!(
            " · priced: {} ({unpriced} unpriced)",
            if priced.is_empty() {
                "none".into()
            } else {
                money_text(&priced)
            }
        ));
    }
    text.push(line);
    let mut model_rows = vec![];
    let mut listed: Vec<_> = models.iter().collect();
    listed.sort_by(|a, b| b.1.replies.cmp(&a.1.replies).then_with(|| a.0.cmp(b.0)));
    omitted.insert("models".into(), json!(listed.len().saturating_sub(MODELS)));
    for (name, m) in listed.into_iter().take(MODELS) {
        let mut row = json!({"model":name,"replies":m.replies,"reported":m.reported,
            "tokens":m.tokens.json_counted(),
            "cost":{"reported":money_json(&m.cost_reported)},
            "submissions":m.submissions,"first_pass_approvals":m.first_pass,
            "change_requests":m.changes,"failed_checks":m.failed,"completed":m.completed});
        if prices.is_some() {
            row["cost"]["priced"] = money_json(&m.cost_priced);
        }
        if m.completed > 0 {
            // Means over the completed submissions that reported a figure;
            // a submission without a report never counts as zero.
            let mut each = m.completed_tokens.json_mean();
            each["cost"] = json!({"reported":mean_json(&m.completed_reported)});
            if prices.is_some() {
                each["cost"]["priced"] = mean_json(&m.completed_priced);
            }
            row["per_completed_task"] = each;
        }
        text.push(format!(
            "  model {}: {} replies · {} submissions · {} first-pass · {} change requests · {} failed checks · {} completed",
            name.unwrap_or("not reported"),
            m.replies,
            m.submissions,
            m.first_pass,
            m.changes,
            m.failed,
            m.completed
        ));
        model_rows.push(row);
    }
    let mut value = json!({"events":events,"reported":rows.len(),"tokens":totals.json_counted(),
        "cost":cost,"top":top,"tasks":leaders,"models":model_rows,"omitted":omitted});
    if complete > 0 {
        let mut shares = serde_json::Map::new();
        shares.insert("records".into(), json!(complete));
        for (kind, (key, _)) in KINDS.iter().enumerate() {
            shares.insert((*key).into(), json!(share(kind)));
        }
        value["shares"] = Value::Object(shares);
    }
    (value, text.join("\n"))
}

fn task_json(key: &(&str, &str), t: &TaskSum, priced: bool) -> Value {
    let work: serde_json::Map<String, Value> = t
        .work
        .iter()
        .map(|(w, tokens)| {
            (
                json!(w).as_str().unwrap_or_default().to_owned(),
                tokens.json_counted(),
            )
        })
        .collect();
    let mut cost = json!({"reported":money_json(&t.reported)});
    if priced {
        cost["priced"] = money_json(&t.priced);
    }
    json!({"session":key.0,"task":key.1,"attempts":t.attempts,"retries":t.attempts.saturating_sub(1),
        "reviews":t.reviews,"verifications":t.verifications,"tokens":t.tokens.json_counted(),"work":work,"cost":cost})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_of_zero_needs_no_rate() {
        let prices = Prices {
            currency: "USD".into(),
            models: BTreeMap::from([("m".into(), [Some(2 * NANOS), None, None, None])]),
        };
        let price = |tokens| prices.price(Some("m"), tokens);
        let whole = Some(1_000_000);
        assert_eq!(price([whole, Some(0), None, Some(0)]), Some(2 * NANOS));
        assert_eq!(price([None, Some(0), None, None]), Some(0));
        assert_eq!(price([whole, Some(1), None, None]), None);
        assert_eq!(price([None; 4]), None);
        assert_eq!(prices.price(Some("other"), [Some(0); 4]), None);
        assert_eq!(prices.price(None, [Some(0); 4]), None);
    }
}
