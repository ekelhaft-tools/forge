//! Plugins: commands a person types and context providers a person registers.
//!
//! A repository never decides what runs. A plugin command runs only when it
//! is typed, and providers come only from `~/.forge/plugins.toml`, each with
//! an absolute program and the root commits of the repositories it may see.
//! Provider output is untrusted data: FORGE checks its shape, never
//! interprets it, and escapes it in text output. What has a secret or a
//! private name goes nowhere: neither to a packet nor to a file.
use crate::{
    Result,
    git::{self, Repo},
    install,
    integration::printable,
    model,
    placement::Placement,
    secrets::Scanner,
    session, workflow,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fmt, fs,
    io::{ErrorKind as IoErrorKind, Read, Seek, SeekFrom, Write},
    panic::resume_unwind,
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, ExitStatus, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// The protocol version FORGE speaks with providers.
pub const PROTOCOL: u64 = 1;
/// Below the user's home directory.
const REGISTRY: &str = ".forge/plugins.toml";
const SECRET: &str = ".forge/plugins.key";
const STATUS: &str = ".forge/plugins/status.json";
/// Next to the status file; writers take turns holding it.
const STATUS_LOCK: &str = "status.lock";
/// How long a status writer waits for another before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// The `plugin_errors` key when no provider could run, so no provider may
/// take this name.
const REGISTRY_ERROR: &str = "registry";
const REGISTRY_LIMIT: usize = 64 * 1024;
const NOTE_LIMIT: usize = 64 * 1024;
const STATUS_LIMIT: usize = 1024 * 1024;
/// The transport cap of an answer, not a context budget.
const STDOUT_LIMIT: usize = 256 * 1024;
const STDERR_LIMIT: usize = 4 * 1024;
const MESSAGE_LIMIT: usize = 200;
const NAME_LIMIT: usize = 64;
const NAME_RULE: &str =
    "use lowercase letters, digits and -, starting with a letter, at most 64 bytes";
const FINGERPRINT_CONTEXT: &str = "forge plugin fingerprint v1";
/// Below the user's home directory: one delivery log per repository.
const DELIVERIES: &str = ".forge/deliveries";
/// How long the delivery log keeps an entry.
const LOG_DAYS: u64 = 30;
/// Only the newest part of a delivery log is read, and a write keeps the
/// file within it.
const LOG_LIMIT: usize = 4 * 1024 * 1024;
/// Fingerprints per record. `kept` still counts every delivered note, so a
/// record with fewer fingerprints than `kept` shows the cut.
const FINGERPRINT_LIMIT: usize = 64;
/// The compact JSON of an event's `context`, which keeps every submission
/// and review far below `git::EVENT_LIMIT`.
const CONTEXT_LIMIT: usize = 8 * 1024;
/// Provider names a replayed session keeps totals for; histories come from
/// untrusted repositories, so the ledger stays small whatever they hold.
const PROVIDER_LIMIT: usize = 256;
/// Most providers that run at the same time.
const CALLS: usize = 8;
const POLL: Duration = Duration::from_millis(10);
/// How long a killed provider's stderr may take to close, for the message.
const GRACE: Duration = Duration::from_millis(50);
/// Where a calling Git process points at its repository. A plugin finds its
/// repository from its working directory instead.
const GIT_LOCATION: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
];

/// `forge plugins` subcommands.
#[derive(clap::Subcommand)]
pub enum Action {
    /// Print the fingerprint of the JSON note in NOTE-FILE for this repository.
    Fingerprint {
        #[arg(value_name = "NOTE-FILE")]
        note: PathBuf,
    },
}

/// A plugin command name: lowercase ASCII letters, digits and `-`, starting
/// with a letter, at most 64 bytes.
fn valid_name(name: &str) -> bool {
    name.len() <= NAME_LIMIT
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// `forge NAME ARGS…` for a NAME no built-in command has: run `forge-NAME`
/// from `PATH` with ARGS, in the `-C` directory, with stdio inherited, and
/// pass its exit code through. Clap matches built-in commands first, so
/// they always win.
///
/// Global options count only before NAME. `forge --json hello x` sets
/// `FORGE_JSON=1` and passes `x`. `forge hello --json x` passes `--json x`
/// unparsed, and `FORGE_JSON` stays unset. `-C` behaves the same way.
pub fn external(dir: &Path, args: &[OsString], json: bool) -> Result<ExitCode> {
    let (raw, rest) = args.split_first().ok_or("missing command name")?;
    let name = raw
        .to_str()
        .filter(|name| valid_name(name))
        .ok_or_else(|| {
            let shown = raw.to_string_lossy();
            format!("invalid command or plugin name {shown:?}: {NAME_RULE}")
        })?;
    let program = resolve(name).ok_or_else(|| {
        format!("no forge command or plugin named {name} (forge-{name} not found on PATH)")
    })?;
    if !dir.is_dir() {
        return Err(format!("{}: not a directory", dir.display()));
    }
    let mut cmd = command(&program, dir)?;
    cmd.args(rest);
    if json {
        cmd.env("FORGE_JSON", "1");
    }
    let status = cmd
        .status()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    // A death by signal has no code and counts as failure.
    Ok(status.code().map_or(ExitCode::FAILURE, |code| {
        u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from)
    }))
}

/// A plugin or provider process: `FORGE_BIN` is this executable, and the
/// Git location variables of a calling Git are removed.
fn command(program: &Path, cwd: &Path) -> Result<Command> {
    let exe = env::current_exe().map_err(|e| format!("current executable: {e}"))?;
    let mut cmd = Command::new(program);
    cmd.current_dir(cwd)
        .env("FORGE_BIN", exe)
        .env_remove("FORGE_JSON");
    for key in GIT_LOCATION {
        cmd.env_remove(key);
    }
    Ok(cmd)
}

/// Absolute `PATH` entries in order. A relative entry such as `.` would let
/// the current directory, often a repository, decide what runs.
fn search_path() -> Vec<PathBuf> {
    env::var_os("PATH")
        .map(|raw| env::split_paths(&raw).filter(|d| d.is_absolute()).collect())
        .unwrap_or_default()
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let runnable = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let runnable = true;
    meta.is_file() && runnable
}

/// The first executable `forge-NAME` on `PATH`.
fn resolve(name: &str) -> Option<PathBuf> {
    let file = format!("forge-{name}{}", env::consts::EXE_SUFFIX);
    search_path()
        .into_iter()
        .map(|dir| dir.join(&file))
        .find(|path| executable(path))
}

/// Every plugin command on `PATH` by name, each at the path `resolve` picks.
fn commands() -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for dir in search_path() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file = entry.file_name();
            let Some(name) = file
                .to_str()
                .and_then(|f| f.strip_prefix("forge-"))
                .and_then(|f| f.strip_suffix(env::consts::EXE_SUFFIX))
            else {
                continue;
            };
            let path = dir.join(&file);
            if valid_name(name)
                && !found.contains_key(name)
                && executable(&path)
                && let Some(path) = path.to_str()
            {
                found.insert(name.to_owned(), path.to_owned());
            }
        }
    }
    found
}

/// Names and aliases of the built-in commands, which a plugin cannot shadow.
fn builtins() -> BTreeSet<String> {
    let mut cli = <crate::Cli as clap::CommandFactory>::command();
    cli.build();
    cli.get_subcommands()
        .flat_map(|c| std::iter::once(c.get_name()).chain(c.get_all_aliases()))
        .map(str::to_owned)
        .collect()
}

/// The repository's identity: the root commits of HEAD, sorted. They are the
/// same in every clone and fork. A repository without commits has none, so
/// no provider applies to it.
pub fn roots(repo: &Repo) -> Result<Vec<String>> {
    if repo.rev("HEAD").is_err() {
        return Ok(vec![]);
    }
    let raw = repo.run(&["rev-list", "--max-parents=0", "HEAD", "--"])?;
    let mut roots = raw
        .lines()
        .map(|line| git::oid(line).map(|()| line.to_owned()))
        .collect::<Result<Vec<_>>>()?;
    roots.sort();
    roots.dedup();
    Ok(roots)
}

/// A context provider from the registry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Provider {
    pub name: String,
    /// The absolute path of the program.
    pub program: String,
    /// Literal arguments after the program.
    pub args: Vec<String>,
    /// Root commits of the repositories the provider may see.
    pub repos: Vec<String>,
    /// Seconds before the call is killed.
    pub timeout: u64,
    /// Bytes of notes per task.
    pub budget: usize,
}

impl Provider {
    /// Whether the provider may see a repository with these root commits.
    pub fn applies(&self, roots: &[String]) -> bool {
        roots.iter().any(|root| self.repos.contains(root))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryFile {
    #[serde(default)]
    context: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    command: Vec<String>,
    #[serde(default)]
    repos: Vec<String>,
    #[serde(default = "default_timeout")]
    timeout: u64,
    #[serde(default = "default_budget")]
    budget: u64,
}

fn default_timeout() -> u64 {
    10
}

fn default_budget() -> u64 {
    8192
}

/// A full commit ID as Git prints it.
pub fn root_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// The providers the user registered, in name order.
#[derive(Debug)]
pub struct Registry {
    pub providers: Vec<Provider>,
}

impl Registry {
    pub fn path() -> Result<PathBuf> {
        Ok(install::home()?.join(REGISTRY))
    }

    /// `~/.forge/plugins.toml`; without the file there are no providers.
    /// Nothing in a repository and no environment variable adds one.
    pub fn load() -> Result<Self> {
        Self::load_from(&Self::path()?)
    }

    fn load_from(path: &Path) -> Result<Self> {
        let Some(raw) = read(path, REGISTRY_LIMIT)? else {
            return Ok(Self { providers: vec![] });
        };
        Self::parse(&raw).map_err(|e| {
            // The message can quote the file. It belongs to no repository, so
            // the deny list applies in full.
            let e = Scanner::open(&[]).map_or_else(|broken| broken, |s| clean(&s, e));
            format!("{}: {}", path.display(), printable(&e))
        })
    }

    /// The errors quote the file as it is, for [`clean`].
    pub fn parse(raw: &str) -> Result<Self> {
        let file: RegistryFile = toml::from_str(raw).map_err(|e| {
            let line = e
                .span()
                .map(|span| raw[..span.start.min(raw.len())].matches('\n').count() + 1);
            let message = e.message().trim().replace('\n', " ");
            match line {
                Some(line) => format!("line {line}: {message}"),
                None => message,
            }
        })?;
        let mut providers = vec![];
        for (name, entry) in file.context {
            model::id(&name).map_err(|_| format!("context: invalid identifier \"{name}\""))?;
            let fail = |message: String| format!("context.{name}: {message}");
            if name == REGISTRY_ERROR {
                return Err(fail(format!(
                    "the name {REGISTRY_ERROR:?} is reserved for registry errors in plugin_errors"
                )));
            }
            let (program, args) = entry
                .command
                .split_first()
                .ok_or_else(|| fail("command is empty".into()))?;
            if !Path::new(program).is_absolute() {
                return Err(fail(format!(
                    "the program \"{program}\" is not an absolute path"
                )));
            }
            if entry.command.iter().any(|arg| arg.contains('\0')) {
                return Err(fail("command contains NUL".into()));
            }
            if let Some(repo) = entry.repos.iter().find(|r| !root_commit(r)) {
                return Err(fail(format!(
                    "repos: \"{repo}\" is not a root commit (40 or 64 lowercase hex)"
                )));
            }
            if !(1..=60).contains(&entry.timeout) {
                return Err(fail("timeout must be 1-60 seconds".into()));
            }
            if !(256..=65536).contains(&entry.budget) {
                return Err(fail("budget must be 256-65536 bytes".into()));
            }
            providers.push(Provider {
                program: program.clone(),
                args: args.to_vec(),
                repos: entry.repos,
                timeout: entry.timeout,
                budget: usize::try_from(entry.budget).map_err(|e| fail(e.to_string()))?,
                name,
            });
        }
        Ok(Self { providers })
    }

    /// The providers that may see a repository with these root commits.
    pub fn in_scope<'a>(&'a self, roots: &'a [String]) -> impl Iterator<Item = &'a Provider> {
        self.providers.iter().filter(move |p| p.applies(roots))
    }
}

/// A regular file of at most `limit` bytes, following symbolic links;
/// `None` when it does not exist.
pub fn read(path: &Path, limit: usize) -> Result<Option<String>> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == IoErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if !meta.is_file() {
        return Err(format!("{}: not a regular file", path.display()));
    }
    if meta.len() > limit as u64 {
        return Err(format!(
            "{}: larger than {} KiB",
            path.display(),
            limit / 1024
        ));
    }
    let mut raw = String::new();
    fs::File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_string(&mut raw))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if raw.len() > limit {
        return Err(format!("{}: grew while reading", path.display()));
    }
    Ok(Some(raw))
}

/// Why FORGE calls a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// `forge plugins --check`: the protocol only, without tasks.
    Check,
    /// The implement and review requests of an execute pass.
    Execute,
    /// The implementer or reviewer row of `forge handoff`.
    Handoff,
}

/// A task a provider may add notes to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TaskRef {
    pub session: String,
    pub task: String,
    /// `implementer` or `reviewer`.
    pub role: String,
    pub owns: Vec<String>,
}

impl TaskRef {
    /// The key of the task's notes in an answer: `SESSION/TASK`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.session, self.task)
    }
}

/// A protocol 1 request, sent on stdin.
#[derive(Clone, Debug)]
pub struct Request {
    pub command: Purpose,
    /// The checkout root, also the provider's working directory.
    pub repo: String,
    pub head: String,
    pub tasks: Vec<TaskRef>,
}

impl Request {
    fn body(&self) -> Value {
        json!({
            "protocol": PROTOCOL,
            "command": self.command,
            "repo": self.repo,
            "head": self.head,
            "tasks": self.tasks,
        })
    }
}

/// A valid answer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Answer {
    pub version: String,
    /// Notes by requested task key, as answered; each note is any JSON value.
    pub tasks: BTreeMap<String, Vec<Value>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// No answer before the provider's timeout; the process was killed.
    Timeout,
    /// The process could not start or exited unsuccessfully.
    Exit,
    /// stdout or stderr went past its limit.
    Oversized,
    /// stdout was not JSON.
    Invalid,
    /// The JSON did not follow the protocol.
    Protocol,
    /// The registry or the repository's identity could not be read, so no
    /// provider ran.
    Registry,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Timeout => "timeout",
            Self::Exit => "exit",
            Self::Oversized => "oversized",
            Self::Invalid => "invalid",
            Self::Protocol => "protocol",
            Self::Registry => "registry",
        })
    }
}

/// A failed provider call. The message is escaped and short.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallError {
    pub kind: ErrorKind,
    pub message: String,
}

impl CallError {
    /// The message escaped and cut to 200 characters.
    fn new(kind: ErrorKind, message: &str) -> Self {
        Self {
            kind,
            message: printable(message).chars().take(MESSAGE_LIMIT).collect(),
        }
    }

    /// Why no provider ran for a command.
    fn registry(message: &str) -> Self {
        Self::new(ErrorKind::Registry, message)
    }
}

/// `base` plus at most the first line of stderr.
fn with_stderr(base: &str, stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    match stderr.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => format!("{base} (stderr: {line})"),
        None => base.to_owned(),
    }
}

/// The text, or only the rule when it has a secret or a private name. Call
/// it before the text is cut or escaped: half a secret matches no rule, and
/// an escape such as `\u{a0}` can hide a name.
fn clean(scanner: &Scanner, text: String) -> String {
    match scanner.matches(&text).first() {
        Some(found) => format!("withheld: {}", found.rule),
        None => text,
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

/// One output pipe of a provider, read in its own thread up to a limit.
struct Capture {
    thread: Option<thread::JoinHandle<Captured>>,
    done: Option<Captured>,
}

#[derive(Default)]
struct Captured {
    data: Vec<u8>,
    oversized: bool,
}

impl Capture {
    fn spawn<R: Read + Send + 'static>(pipe: Option<R>, limit: usize) -> Self {
        let thread = pipe.map(|pipe| {
            thread::spawn(move || {
                // One byte past the limit tells a full pipe from an oversized
                // one. Returning drops the pipe, so further writes fail.
                let mut data = vec![];
                let _ = pipe.take(limit as u64 + 1).read_to_end(&mut data);
                let oversized = data.len() > limit;
                data.truncate(limit);
                if oversized {
                    // The cut can be in the middle of a secret.
                    let end = data.iter().rposition(u8::is_ascii_whitespace);
                    data.truncate(end.unwrap_or(0));
                }
                Captured { data, oversized }
            })
        });
        let done = thread.is_none().then(Captured::default);
        Self { thread, done }
    }

    /// Collect the result once the reader has finished; never blocks.
    fn poll(&mut self) {
        if let Some(thread) = self.thread.take_if(|t| t.is_finished()) {
            self.done = Some(thread.join().unwrap_or_default());
        }
    }

    fn finished(&self) -> bool {
        self.done.is_some()
    }

    fn oversized(&self) -> bool {
        self.done.as_ref().is_some_and(|c| c.oversized)
    }

    fn data(&self) -> &[u8] {
        self.done.as_ref().map_or(&[], |c| &c.data)
    }
}

enum Stop {
    Finished(ExitStatus),
    Oversized,
    Timeout,
    Lost(String),
}

/// Held while a provider starts. Without an atomic way to create its pipes,
/// as on macOS, a provider that starts at the same moment could inherit them
/// and keep them open until it ends.
static STARTING: Mutex<()> = Mutex::new(());

fn spawn(provider: &Provider, request: &Request) -> Result<Child> {
    let mut input = tempfile::tempfile().map_err(|e| e.to_string())?;
    writeln!(input, "{}", request.body())
        .and_then(|()| input.rewind())
        .map_err(|e| e.to_string())?;
    let mut command = command(Path::new(&provider.program), Path::new(&request.repo))?;
    command
        .args(&provider.args)
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let _starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    command.spawn().map_err(|e| e.to_string())
}

/// [`call`] all `providers`, up to [`CALLS`] of them at the same time. The
/// results come in the order of `providers`.
fn call_all<'a>(
    providers: &[&'a Provider],
    request: &Request,
    scanner: &Scanner,
) -> Vec<(&'a Provider, std::result::Result<Answer, CallError>)> {
    let mut results = Vec::with_capacity(providers.len());
    for group in providers.chunks(CALLS) {
        thread::scope(|scope| {
            let calls: Vec<_> = group
                .iter()
                .map(|&p| (p, scope.spawn(move || call(p, request, scanner))))
                .collect();
            for (provider, call) in calls {
                let result = call.join().unwrap_or_else(|e| resume_unwind(e));
                results.push((provider, result));
            }
        });
    }
    results
}

/// Call a provider: the request on stdin, the answer on stdout. The process
/// runs in the checkout and is killed at its timeout. The caller records the
/// outcome with [`record`]. The version and the error are clean; the notes
/// are as answered.
pub fn call(
    provider: &Provider,
    request: &Request,
    scanner: &Scanner,
) -> std::result::Result<Answer, CallError> {
    let error = |kind, message| CallError::new(kind, &clean(scanner, message));
    let mut child = spawn(provider, request)
        .map_err(|e| error(ErrorKind::Exit, format!("could not start: {e}")))?;
    let mut stdout = Capture::spawn(child.stdout.take(), STDOUT_LIMIT);
    let mut stderr = Capture::spawn(child.stderr.take(), STDERR_LIMIT);
    let deadline = Instant::now() + Duration::from_secs(provider.timeout);
    let mut status = None;
    let stop = loop {
        stdout.poll();
        stderr.poll();
        if stdout.oversized() || stderr.oversized() {
            break Stop::Oversized;
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(done) => status = done,
                Err(e) => break Stop::Lost(e.to_string()),
            }
        }
        // A grandchild that keeps a pipe open holds the call until the timeout.
        if let Some(status) = status
            && stdout.finished()
            && stderr.finished()
        {
            break Stop::Finished(status);
        }
        if Instant::now() >= deadline {
            break Stop::Timeout;
        }
        thread::sleep(POLL);
    };
    if !matches!(stop, Stop::Finished(_)) {
        // Reap the child; readers of pipes a grandchild still holds are left
        // to finish on their own.
        let _ = child.kill();
        let _ = child.wait();
        let grace = Instant::now() + GRACE;
        while !stderr.finished() && Instant::now() < grace {
            thread::sleep(POLL);
            stderr.poll();
        }
    }
    let fail = |kind, base: &str| error(kind, with_stderr(base, stderr.data()));
    match stop {
        Stop::Oversized if stdout.oversized() => Err(fail(
            ErrorKind::Oversized,
            &format!("stdout exceeds {} KiB", STDOUT_LIMIT / 1024),
        )),
        Stop::Oversized => Err(fail(
            ErrorKind::Oversized,
            &format!("stderr exceeds {} KiB", STDERR_LIMIT / 1024),
        )),
        Stop::Timeout => Err(fail(
            ErrorKind::Timeout,
            &format!("no answer within {} s", provider.timeout),
        )),
        Stop::Lost(e) => Err(fail(ErrorKind::Exit, &format!("could not wait: {e}"))),
        Stop::Finished(status) if !status.success() => Err(fail(
            ErrorKind::Exit,
            &status.code().map_or("terminated by a signal".into(), |c| {
                format!("exit code {c}")
            }),
        )),
        Stop::Finished(_) => {
            let keys: BTreeSet<String> = request.tasks.iter().map(TaskRef::key).collect();
            let mut answer =
                answer(stdout.data(), &keys).map_err(|(kind, base)| fail(kind, &base))?;
            answer.version = clean(scanner, answer.version);
            Ok(answer)
        }
    }
}

/// A provider's `version`: 1-64 bytes without control characters.
fn valid_version(version: &str) -> bool {
    (1..=64).contains(&version.len()) && !version.chars().any(char::is_control)
}

/// Check an answer against the protocol and the requested task keys. The
/// errors quote it as it is, for [`clean`].
fn answer(raw: &[u8], keys: &BTreeSet<String>) -> std::result::Result<Answer, (ErrorKind, String)> {
    let protocol = |message: String| (ErrorKind::Protocol, message);
    let value: Value = serde_json::from_slice(raw)
        .map_err(|e| (ErrorKind::Invalid, format!("stdout is not JSON: {e}")))?;
    let Value::Object(mut map) = value else {
        return Err(protocol("the answer is not a JSON object".into()));
    };
    if map.get("protocol").and_then(Value::as_u64) != Some(PROTOCOL) {
        return Err(protocol(format!("expected protocol {PROTOCOL}")));
    }
    if let Some(key) = map
        .keys()
        .find(|k| !matches!(k.as_str(), "protocol" | "version" | "tasks"))
    {
        return Err(protocol(format!("unknown key \"{key}\"")));
    }
    let version = match map.remove("version") {
        Some(Value::String(v)) if valid_version(&v) => v,
        _ => {
            return Err(protocol(
                "version must be 1-64 bytes without control characters".into(),
            ));
        }
    };
    let Some(Value::Object(answered)) = map.remove("tasks") else {
        return Err(protocol("tasks must be an object".into()));
    };
    let mut tasks = BTreeMap::new();
    for (key, notes) in answered {
        if !keys.contains(&key) {
            return Err(protocol(format!("unknown task \"{key}\"")));
        }
        let Value::Array(notes) = notes else {
            return Err(protocol(format!("notes for \"{key}\" are not an array")));
        };
        tasks.insert(key, notes);
    }
    Ok(Answer { version, tasks })
}

/// The bytes of notes one packet may carry: `plugin_bytes` in the
/// repository's `.forge/budget.toml` at the dispatcher revision, `0` for no
/// limit. `workflow::budget` reads it, next to the other limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketBudget(pub usize);

/// How many of a provider's notes one packet kept and dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Trim {
    pub kept: usize,
    pub dropped: usize,
}

/// A provider's notes that a packet does not get, because the secret scan
/// found something in them: how many, and the rules that matched.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Withheld {
    pub count: usize,
    pub rules: BTreeSet<&'static str>,
}

/// What providers add to one packet: `plugins`, `plugins_truncated`,
/// `plugins_withheld` and `plugin_errors`, each keyed by provider name. Empty
/// maps are left out, so a packet without provider output looks exactly as
/// before.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Delivery {
    /// Kept notes in the provider's order.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins: BTreeMap<String, Vec<Value>>,
    /// Providers that lost notes to a budget.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins_truncated: BTreeMap<String, Trim>,
    /// Providers that lost notes to the secret scan, which comes first.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins_withheld: BTreeMap<String, Withheld>,
    /// Failed calls, or `registry` when no provider could run.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_errors: BTreeMap<String, CallError>,
}

impl Delivery {
    /// Add the non-empty fields to a JSON object.
    pub fn attach(&self, row: &mut Value) {
        if let (Value::Object(row), Value::Object(fields)) = (row, json!(self)) {
            row.extend(fields);
        }
    }
}

/// A note's weight against the budgets: the length of its compact JSON.
fn size(note: &Value) -> usize {
    note.to_string().len()
}

/// The rules that match a note: in its JSON, where a name and its value stand
/// together, and in each string by itself, without the escapes of JSON.
fn rules(scanner: &Scanner, note: &Value) -> BTreeSet<&'static str> {
    let mut found = scanner.matches(&note.to_string());
    let mut values = vec![note];
    while let Some(value) = values.pop() {
        match value {
            Value::String(text) => found.extend(scanner.matches(text)),
            Value::Array(list) => values.extend(list),
            Value::Object(map) => {
                found.extend(map.keys().flat_map(|key| scanner.matches(key)));
                values.extend(map.values());
            }
            _ => {}
        }
    }
    found.iter().map(|m| m.rule).collect()
}

/// Fit one packet's notes into the budgets. `answered` maps provider names
/// to their per-task budget and their notes in the provider's order. Notes
/// are kept whole, never cut:
///
/// 1. Each provider keeps its notes in order until the next one would pass
///    its own budget.
/// 2. Then providers in name order keep those notes while the packet total
///    stays within `packet`. The first note that does not fit ends the
///    packet, so a later provider never jumps the queue. `0` means no limit.
///
/// Every provider that lost a note is marked with its kept and dropped
/// counts. A provider whose notes were all dropped appears only in the mark.
pub fn trim(answered: &BTreeMap<String, (usize, Vec<Value>)>, packet: usize) -> Delivery {
    let mut delivery = Delivery::default();
    let mut total = 0usize;
    let mut full = false;
    for (name, (budget, notes)) in answered {
        // 1. The provider's own budget.
        let mut own = 0usize;
        let mut fitting = 0;
        for note in notes {
            own = own.saturating_add(size(note));
            if own > *budget {
                break;
            }
            fitting += 1;
        }
        // 2. The packet total, in name order.
        let mut kept = vec![];
        for note in &notes[..fitting] {
            let next = total.saturating_add(size(note));
            if full || (packet != 0 && next > packet) {
                full = true;
                break;
            }
            total = next;
            kept.push(note.clone());
        }
        let dropped = notes.len() - kept.len();
        if dropped > 0 {
            delivery.plugins_truncated.insert(
                name.clone(),
                Trim {
                    kept: kept.len(),
                    dropped,
                },
            );
        }
        if !kept.is_empty() {
            delivery.plugins.insert(name.clone(), kept);
        }
    }
    delivery
}

/// What the providers in scope answered for one command, before trimming.
#[derive(Debug)]
pub struct Collected {
    command: Purpose,
    /// By task key, then provider name: the provider's budget and notes.
    notes: BTreeMap<String, BTreeMap<String, (usize, Vec<Value>)>>,
    /// By task key, then provider name: what the secret scan took out.
    withheld: BTreeMap<String, BTreeMap<String, Withheld>>,
    /// One call serves every task, so its error applies to every task.
    errors: BTreeMap<String, CallError>,
    /// The `version` of each provider that answered.
    versions: BTreeMap<String, String>,
    /// The root commits, once a provider ran; they key the fingerprints.
    roots: Vec<String>,
}

impl Collected {
    fn new(command: Purpose) -> Self {
        Self {
            command,
            notes: BTreeMap::new(),
            withheld: BTreeMap::new(),
            errors: BTreeMap::new(),
            versions: BTreeMap::new(),
            roots: vec![],
        }
    }

    /// Whether no provider answered a note or failed.
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty() && self.withheld.is_empty() && self.errors.is_empty()
    }

    /// Take the answer of a provider. Notes with a finding never reach the
    /// budgets, so they cost the others nothing.
    fn take(&mut self, provider: &Provider, answer: Answer, scanner: &Scanner) {
        let name = &provider.name;
        self.versions.insert(name.clone(), answer.version);
        for (key, notes) in answer.tasks {
            let mut kept = vec![];
            let mut withheld = Withheld::default();
            for note in notes {
                let rules = rules(scanner, &note);
                if rules.is_empty() {
                    kept.push(note);
                } else {
                    withheld.count += 1;
                    withheld.rules.extend(rules);
                }
            }
            if withheld.count > 0 {
                let task = self.withheld.entry(key.clone()).or_default();
                task.insert(name.clone(), withheld);
            }
            if !kept.is_empty() {
                let task = self.notes.entry(key).or_default();
                task.insert(name.clone(), (provider.budget, kept));
            }
        }
    }

    /// The delivery for the packet of task `key`, trimmed to `packet` bytes.
    pub fn delivery(&self, key: &str, packet: usize) -> Delivery {
        let mut delivery = self
            .notes
            .get(key)
            .map(|answered| trim(answered, packet))
            .unwrap_or_default();
        delivery.plugins_withheld = self.withheld.get(key).cloned().unwrap_or_default();
        delivery.plugin_errors.clone_from(&self.errors);
        delivery
    }
}

/// Call every provider in this repository's scope once with all `tasks` and
/// record each call's status. Never fails and never calls without tasks. A
/// malformed registry, an unreadable identity or a secret scan that cannot
/// start runs no provider and becomes the `registry` error of every task. A
/// status that cannot be saved is a warning on stderr.
pub fn collect(repo: &Repo, head: &str, command: Purpose, tasks: &[TaskRef]) -> Collected {
    let mut out = Collected::new(command);
    if tasks.is_empty() {
        return out;
    }
    // Without registered providers, nothing else runs: not even Git.
    let scoped = Registry::load().and_then(|registry| {
        if registry.providers.is_empty() {
            return Ok((vec![], vec![]));
        }
        let roots = roots(repo).map_err(|e| format!("root commits: {e}"))?;
        let scoped: Vec<Provider> = registry.in_scope(&roots).cloned().collect();
        Ok((scoped, roots))
    });
    let providers = match scoped {
        Ok((providers, _)) if providers.is_empty() => return out,
        Ok((providers, roots)) => {
            out.roots = roots;
            providers
        }
        Err(e) => {
            // The message can quote the registry. Without root commits the
            // deny list applies in full.
            let scanner = Scanner::open(&roots(repo).unwrap_or_default());
            let message = scanner.map_or_else(|broken| broken, |scanner| clean(&scanner, e));
            out.errors
                .insert(REGISTRY_ERROR.into(), CallError::registry(&message));
            return out;
        }
    };
    let scanner = match Scanner::open(&out.roots) {
        Ok(scanner) => scanner,
        Err(e) => {
            out.errors
                .insert(REGISTRY_ERROR.into(), CallError::registry(&e));
            return out;
        }
    };
    let Some(checkout) = repo.root.to_str() else {
        out.errors.insert(
            REGISTRY_ERROR.into(),
            CallError::registry("checkout path is not UTF-8"),
        );
        return out;
    };
    let request = Request {
        command,
        repo: checkout.to_owned(),
        head: head.to_owned(),
        tasks: tasks.to_vec(),
    };
    let mut unsaved = None;
    let called: Vec<&Provider> = providers.iter().collect();
    for (provider, result) in call_all(&called, &request, &scanner) {
        if let Err(e) = record(&provider.name, result.as_ref().err()) {
            unsaved.get_or_insert(e);
        }
        match result {
            Ok(answer) => out.take(provider, answer, &scanner),
            Err(error) => {
                out.errors.insert(provider.name.clone(), error);
            }
        }
    }
    if let Some(e) = unsaved {
        warn(&format!("plugin status not saved: {e}"));
    }
    out
}

/// A problem that must not fail the command, on stderr.
fn warn(message: &str) {
    eprintln!("forge: warning: {}", printable(message));
}

/// What one provider delivered to one packet, as the delivery log and the
/// `context` of `Submitted` and `Reviewed` events record it: sizes, counts,
/// the error kind and keyed fingerprints, never a note or an error message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// The provider, or `registry` when none could run.
    pub provider: String,
    /// The answer's `version`; absent when the call failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Bytes of the delivered notes, as compact JSON.
    pub bytes: usize,
    pub kept: usize,
    pub dropped: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorKind>,
    /// Keyed fingerprints of the first [`FINGERPRINT_LIMIT`] delivered notes,
    /// in the provider's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fingerprints: Vec<String>,
}

/// 32 lowercase hex characters, as [`fingerprint`] cuts them.
fn valid_fingerprint(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

impl Record {
    /// Check a record read from an event or the delivery log, both untrusted,
    /// for its form only: known fields, a valid name, a bounded version, and
    /// well-formed fingerprints, no more than the notes kept. How the counts
    /// relate is the writer's business, so a release that records more or
    /// fewer fingerprints never makes older or newer histories unreadable.
    pub fn check(&self) -> Result<()> {
        model::id(&self.provider).map_err(|e| format!("context: provider: {e}"))?;
        let fail = |message: &str| Err(format!("context: {}: {message}", self.provider));
        if self.version.as_deref().is_some_and(|v| !valid_version(v)) {
            return fail("version must be 1-64 bytes without control characters");
        }
        if self.fingerprints.len() > self.kept {
            return fail("more fingerprints than kept notes");
        }
        if !self.fingerprints.iter().all(|f| valid_fingerprint(f)) {
            return fail("fingerprints must be 32 lowercase hex characters");
        }
        Ok(())
    }
}

impl Collected {
    /// The records of one packet's delivery: one per provider that appears in
    /// it, in name order. `key` fingerprints the kept notes.
    fn records(&self, delivery: &Delivery, key: Option<&[u8; 32]>) -> Vec<Record> {
        let names: BTreeSet<&String> = delivery
            .plugins
            .keys()
            .chain(delivery.plugins_truncated.keys())
            .chain(delivery.plugins_withheld.keys())
            .chain(delivery.plugin_errors.keys())
            .collect();
        names
            .into_iter()
            .map(|name| {
                if let Some(error) = delivery.plugin_errors.get(name) {
                    return Record {
                        provider: name.clone(),
                        version: None,
                        bytes: 0,
                        kept: 0,
                        dropped: 0,
                        error: Some(error.kind),
                        fingerprints: vec![],
                    };
                }
                let notes = delivery.plugins.get(name).map_or(&[][..], Vec::as_slice);
                Record {
                    provider: name.clone(),
                    version: self.versions.get(name).cloned(),
                    bytes: notes.iter().map(size).sum(),
                    kept: notes.len(),
                    dropped: delivery
                        .plugins_truncated
                        .get(name)
                        .map_or(0, |t| t.dropped),
                    error: None,
                    fingerprints: key.map_or_else(Vec::new, |key| {
                        notes
                            .iter()
                            .take(FINGERPRINT_LIMIT)
                            .map(|note| fingerprint(key, note))
                            .collect()
                    }),
                }
            })
            .collect()
    }
}

/// One emitted packet whose delivery the log records.
pub struct Emitted<'a> {
    pub task: &'a TaskRef,
    /// The task's round when the packet was emitted: see [`Wanted::round`].
    pub round: u64,
    /// An execute packet's `request_id`; `None` for a handoff row.
    pub request_id: Option<&'a str>,
    pub delivery: &'a Delivery,
}

/// One line of the delivery log: what one packet delivered, and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogEntry {
    /// Seconds since the Unix epoch.
    at: u64,
    command: Purpose,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    session: String,
    task: String,
    role: String,
    round: u64,
    records: Vec<Record>,
}

impl LogEntry {
    /// The log is untrusted too: its records reach committed events.
    fn check(&self) -> Result<()> {
        model::id(&self.session)?;
        model::id(&self.task)?;
        if !matches!(self.role.as_str(), "implementer" | "reviewer")
            || !matches!(self.command, Purpose::Execute | Purpose::Handoff)
            || self.records.is_empty()
        {
            return Err("unexpected delivery log entry".into());
        }
        self.records.iter().try_for_each(Record::check)
    }

    /// Everything but the time: the same delivery, whenever it was made.
    fn key(&self) -> impl PartialEq + '_ {
        let Self {
            at: _,
            command,
            request_id,
            session,
            task,
            role,
            round,
            records,
        } = self;
        (command, request_id, session, task, role, round, records)
    }

    /// Whether an event for `wanted` records this entry. An execute reply
    /// takes its own request's entries and the handoff rows of its round; a
    /// manual command takes every entry of its round, whichever command
    /// emitted it.
    fn matches(&self, wanted: &Wanted<'_>) -> bool {
        let round = self.session == wanted.session
            && self.task == wanted.task
            && self.role == wanted.role
            && self.round == wanted.round;
        match wanted.request_id {
            Some(id) => {
                self.request_id.as_deref() == Some(id)
                    || (round && self.command == Purpose::Handoff)
            }
            None => round,
        }
    }
}

/// The delivery log of one repository, `~/.forge/deliveries/<key>.jsonl`.
/// The key is the FORGE repository key that also names
/// `~/.forge/worktrees/<key>`, never anything derived from the fingerprint
/// key.
struct Log {
    path: PathBuf,
    /// [`LOG_LIMIT`], smaller in tests.
    limit: usize,
}

impl Log {
    /// The log of the repository at `place` in the deliveries directory.
    fn of(dir: &Path, place: &Placement) -> Result<Self> {
        let key = place
            .root
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("missing repository key")?;
        model::id(key)?;
        Ok(Self::at(dir.join(format!("{key}.jsonl"))))
    }

    fn at(path: PathBuf) -> Self {
        Self {
            path,
            limit: LOG_LIMIT,
        }
    }

    /// The valid entries of the last [`LOG_DAYS`], and not dated more than a
    /// day ahead, among the newest `limit` bytes. A missing log is empty; a
    /// line that is not a valid entry is skipped.
    fn read(&self, now: u64) -> Result<Vec<LogEntry>> {
        let fail = |e: std::io::Error| format!("{}: {e}", self.path.display());
        let mut file = match fs::File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == IoErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(fail(e)),
        };
        let meta = file.metadata().map_err(fail)?;
        if !meta.is_file() {
            return Err(format!("{}: not a regular file", self.path.display()));
        }
        let start = meta.len().saturating_sub(self.limit as u64);
        let mut raw = vec![];
        file.seek(SeekFrom::Start(start))
            .and_then(|_| file.take(self.limit as u64).read_to_end(&mut raw))
            .map_err(fail)?;
        let raw = String::from_utf8_lossy(&raw);
        let cutoff = now.saturating_sub(LOG_DAYS * 24 * 60 * 60);
        // An entry from more than a day ahead would outlive every pruning.
        let ahead = now.saturating_add(24 * 60 * 60);
        // A read that starts inside the file starts inside a line.
        let skip = usize::from(start > 0);
        Ok(raw
            .lines()
            .skip(skip)
            .filter_map(|line| serde_json::from_str::<LogEntry>(line).ok())
            .filter(|entry| (cutoff..=ahead).contains(&entry.at) && entry.check().is_ok())
            .collect())
    }

    /// Add entries while holding the log's lock, so concurrent writers lose
    /// nothing. Entries older than [`LOG_DAYS`] and earlier copies of the same
    /// deliveries go; the oldest go too while the file would pass its limit.
    /// The file is replaced atomically with mode 0600.
    fn append(&self, new: Vec<LogEntry>, now: u64) -> Result<()> {
        let dir = self.path.parent().ok_or("missing log directory")?;
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let _lock = lock(&self.path.with_extension("lock"))?;
        let mut entries: Vec<LogEntry> = self
            .read(now)?
            .into_iter()
            .filter(|old| !new.iter().any(|entry| entry.key() == old.key()))
            .collect();
        entries.extend(new);
        let lines = entries
            .iter()
            .map(serde_json::to_string)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let mut total: usize = lines.iter().map(|line| line.len() + 1).sum();
        let mut first = 0;
        while total > self.limit && first < lines.len() {
            total -= lines[first].len() + 1;
            first += 1;
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| e.to_string())?;
        }
        for line in &lines[first..] {
            writeln!(tmp, "{line}").map_err(|e| e.to_string())?;
        }
        tmp.persist(&self.path)
            .map_err(|e| format!("{}: {}", self.path.display(), e.error))?;
        Ok(())
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The deliveries directory below the user's home, if there is a home.
fn deliveries() -> Option<PathBuf> {
    install::home().ok().map(|home| home.join(DELIVERIES))
}

/// Append what each packet of one command delivered to the repository's
/// delivery log, before the packets are printed. Never fails: a problem is a
/// warning, and when the fingerprint key cannot be had, nothing is recorded
/// rather than an unkeyed hash.
pub fn log<P: std::borrow::Borrow<Placement>>(
    place: impl FnOnce() -> Result<P>,
    collected: &Collected,
    packets: &[Emitted<'_>],
) {
    let own = |dir: &Path| place().and_then(|place| Log::of(dir, place.borrow()));
    log_in(deliveries().as_deref(), unix_now(), own, collected, packets);
}

/// [`log`] below `dir`, with `own` naming this repository's log there.
fn log_in(
    dir: Option<&Path>,
    now: u64,
    own: impl FnOnce(&Path) -> Result<Log>,
    collected: &Collected,
    packets: &[Emitted<'_>],
) {
    // Without a home there is no registry either; every packet already
    // carries that registry error, and no log can hold it.
    let Some(dir) = dir else { return };
    if packets.iter().all(|p| *p.delivery == Delivery::default()) {
        return;
    }
    let key = if packets.iter().any(|p| !p.delivery.plugins.is_empty()) {
        match key(&collected.roots) {
            Ok(key) => Some(key),
            Err(e) => {
                warn(&format!("delivery log: {e}; nothing recorded"));
                return;
            }
        }
    } else {
        None
    };
    let entries: Vec<LogEntry> = packets
        .iter()
        .filter_map(|p| {
            let records = collected.records(p.delivery, key.as_ref());
            (!records.is_empty()).then(|| LogEntry {
                at: now,
                command: collected.command,
                request_id: p.request_id.map(str::to_owned),
                session: p.task.session.clone(),
                task: p.task.task.clone(),
                role: p.task.role.clone(),
                round: p.round,
                records,
            })
        })
        .collect();
    if entries.is_empty() {
        return;
    }
    if let Err(e) = own(dir).and_then(|log| log.append(entries, now)) {
        warn(&format!("delivery log: {e}"));
    }
}

/// Which logged deliveries a submission or review records.
pub struct Wanted<'a> {
    pub session: &'a str,
    pub task: &'a str,
    /// `implementer` for a submission, `reviewer` for a review.
    pub role: &'a str,
    /// The task's round before the event: how many `Submitted` and
    /// `Released` events it has had. It never resets, so neither a new owner
    /// nor a revision submitted again finds an earlier round's deliveries.
    /// Reviews do not count. Should a second review of the same submission
    /// ever be recorded (the state refuses one today), it lists the reviewer
    /// deliveries of its round again: FORGE cannot tell which reviewer
    /// received which packet, and for tracing a repeated record is better
    /// than a missing one.
    pub round: u64,
    /// The request an execute reply answers; `None` for a manual command.
    pub request_id: Option<&'a str>,
}

/// An event's optional `context` and `context_omitted`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub records: Option<Vec<Record>>,
    pub omitted: Option<usize>,
}

/// The deliveries a submission or review records, from this repository's
/// log. Never fails: a problem is a warning and records nothing. The log can
/// be older than a name on the deny list, so its records are scanned again.
pub fn context<P: std::borrow::Borrow<Placement>>(
    place: impl FnOnce() -> Result<P>,
    wanted: &Wanted<'_>,
) -> Context {
    let mut roots = vec![];
    let own = |dir: &Path| {
        let place = place()?;
        let place = place.borrow();
        // Without root commits the deny list applies in full.
        let main = place.main().and_then(|repo| self::roots(&repo));
        roots = main.unwrap_or_default();
        Log::of(dir, place)
    };
    let context = context_in(deliveries().as_deref(), unix_now(), own, wanted);
    if context.records.is_none() {
        return context;
    }
    match Scanner::open(&roots) {
        Ok(scanner) => scanned(&scanner, context),
        Err(e) => {
            warn(&format!("delivery log: {e}; nothing recorded"));
            Context::default()
        }
    }
}

/// The context without the versions, and without the records of providers,
/// that have a finding.
fn scanned(scanner: &Scanner, context: Context) -> Context {
    let mut records: Vec<Record> = vec![];
    // Many records can have the same finding.
    let mut warnings = BTreeSet::new();
    for mut record in context.records.into_iter().flatten() {
        if let Some(found) = scanner.matches(&record.provider).first() {
            let rule = found.rule;
            warnings.insert(format!(
                "delivery log: the name of a provider has a finding ({rule}); its record is left out"
            ));
            continue;
        }
        let version = record.version.as_deref().unwrap_or_default();
        if let Some(found) = scanner.matches(version).first() {
            let (name, rule) = (&record.provider, found.rule);
            warnings.insert(format!(
                "delivery log: the version of {name} has a finding ({rule}) and is left out"
            ));
            record.version = None;
        }
        // Two records can differ in the version only.
        if !records.contains(&record) {
            records.push(record);
        }
    }
    warnings.iter().for_each(|warning| warn(warning));
    Context {
        omitted: context.omitted.filter(|_| !records.is_empty()),
        records: (!records.is_empty()).then_some(records),
    }
}

/// Every delivery log is user-wide, so a repository without plugins must not
/// pay for the logs of others. Candidates are found without Git: only when
/// some log holds a matching entry, or a log cannot be read and so might, is
/// the placement computed, and then only this repository's own log counts.
/// Damaged lines and other repositories' unreadable logs stay silent; this
/// repository's own log warns once its path is known. `own` computes the
/// placement and names this repository's log below `dir`.
fn context_in(
    dir: Option<&Path>,
    now: u64,
    own: impl FnOnce(&Path) -> Result<Log>,
    wanted: &Wanted<'_>,
) -> Context {
    // Without a home directory no delivery was ever logged.
    let Some(dir) = dir else {
        return Context::default();
    };
    let mut matched = BTreeMap::new();
    // A directory that cannot be listed hides this repository's log too.
    let mut unsure = false;
    match fs::read_dir(dir) {
        Ok(files) => {
            for file in files {
                let Ok(file) = file else {
                    unsure = true;
                    continue;
                };
                let path = file.path();
                if path.extension().is_none_or(|e| e != "jsonl") {
                    continue;
                }
                match Log::at(path.clone()).read(now) {
                    Ok(entries) => {
                        let entries: Vec<LogEntry> =
                            entries.into_iter().filter(|e| e.matches(wanted)).collect();
                        if !entries.is_empty() {
                            matched.insert(path, entries);
                        }
                    }
                    Err(_) => unsure = true,
                }
            }
        }
        Err(e) if e.kind() == IoErrorKind::NotFound => {}
        Err(_) => unsure = true,
    }
    if matched.is_empty() && !unsure {
        return Context::default();
    }
    let own = match own(dir) {
        Ok(own) => own,
        Err(e) => {
            // Only a known delivery is worth a warning: a session on a
            // single branch has no placement and is fine without one.
            if !matched.is_empty() {
                warn(&format!("delivery log: {e}; nothing recorded"));
            }
            return Context::default();
        }
    };
    if let Some(entries) = matched.remove(&own.path) {
        return select(entries.iter());
    }
    if !unsure {
        return Context::default();
    }
    match own.read(now) {
        Ok(entries) => select(entries.iter().filter(|e| e.matches(wanted))),
        Err(e) => {
            warn(&format!("delivery log: {e}"));
            Context::default()
        }
    }
}

/// Each distinct record of the matching entries once, in the order of its
/// latest delivery. The newest are kept while the context stays within
/// [`CONTEXT_LIMIT`]; the older rest is only counted.
fn select<'a>(entries: impl DoubleEndedIterator<Item = &'a LogEntry>) -> Context {
    let mut seen = BTreeSet::new();
    let mut records = vec![];
    let mut size = 2;
    let mut omitted = 0;
    for record in entries.rev().flat_map(|entry| entry.records.iter().rev()) {
        let raw = json!(record).to_string();
        let weight = raw.len() + 1;
        if !seen.insert(raw) {
            continue;
        }
        if omitted == 0 && size + weight <= CONTEXT_LIMIT {
            size += weight;
            records.push(record.clone());
        } else {
            omitted += 1;
        }
    }
    records.reverse();
    Context {
        omitted: (omitted > 0 && !records.is_empty()).then_some(omitted),
        records: (!records.is_empty()).then_some(records),
    }
}

/// What one provider's recorded deliveries add up to. Every counter
/// saturates: a crafted history can make it wrong, never make it panic.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ProviderTotals {
    /// Records of answered calls: the provider reached the packet.
    pub deliveries: u64,
    /// Records of failed calls, by error kind.
    pub errors: BTreeMap<ErrorKind, u64>,
    /// Answered calls that lost notes to a budget (`dropped > 0`).
    pub trimmed: u64,
    /// Bytes of the delivered notes.
    pub bytes: u64,
}

/// The deliveries a session's events recorded, as totals per provider:
/// `forge analytics` reads them. Bounded in size whatever the history holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Deliveries {
    /// Per provider name, in name order, at most [`PROVIDER_LIMIT`] names.
    pub providers: BTreeMap<String, ProviderTotals>,
    /// Records of provider names past that limit, counted but not by name.
    pub unlisted: u64,
    /// Older distinct deliveries the events left out (`context_omitted`).
    pub omitted: u64,
}

impl Deliveries {
    /// Add the `context` and `context_omitted` of one replayed event.
    pub fn add(&mut self, records: Option<&[Record]>, omitted: Option<usize>) {
        for record in records.unwrap_or_default() {
            let full = self.providers.len() >= PROVIDER_LIMIT;
            let totals = match self.providers.get_mut(&record.provider) {
                Some(totals) => totals,
                None if full => {
                    self.unlisted = self.unlisted.saturating_add(1);
                    continue;
                }
                None => self.providers.entry(record.provider.clone()).or_default(),
            };
            match record.error {
                Some(kind) => {
                    let count = totals.errors.entry(kind).or_default();
                    *count = count.saturating_add(1);
                }
                None => {
                    totals.deliveries = totals.deliveries.saturating_add(1);
                    totals.trimmed = totals.trimmed.saturating_add(u64::from(record.dropped > 0));
                    totals.bytes = totals.bytes.saturating_add(record.bytes as u64);
                }
            }
        }
        self.omitted = self.omitted.saturating_add(omitted.unwrap_or(0) as u64);
    }
}

/// The per-repository fingerprint key from the secret and the root commits,
/// sorted and joined by newlines.
fn derive(secret: &[u8; 32], roots: &[String]) -> [u8; 32] {
    let mut roots = roots.to_vec();
    roots.sort();
    roots.dedup();
    let mut material = secret.to_vec();
    material.extend_from_slice(roots.join("\n").as_bytes());
    blake3::derive_key(FINGERPRINT_CONTEXT, &material)
}

/// The fingerprint key for a repository with these root commits. Creates
/// the secret `~/.forge/plugins.key` on first use.
pub fn key(roots: &[String]) -> Result<[u8; 32]> {
    if roots.is_empty() {
        return Err("this repository has no commits, so no root commits key a fingerprint".into());
    }
    Ok(derive(&secret()?, roots))
}

/// A note's fingerprint: the first 32 hex characters of its keyed hash. The
/// key keeps a guessed note from being confirmed by the records, and keeps
/// one note unlinkable across repositories.
pub fn fingerprint(key: &[u8; 32], note: &Value) -> String {
    // Compact JSON; object keys keep their order (`preserve_order`).
    let compact = note.to_string();
    blake3::keyed_hash(key, compact.as_bytes()).to_hex()[..32].to_owned()
}

/// A key for another purpose, derived from the secret under its own context,
/// so it neither equals nor reveals a fingerprint key. Without a secret,
/// `create` makes one; otherwise there is no key.
pub fn derived_key(context: &str, create: bool) -> Result<Option<[u8; 32]>> {
    let secret = if create {
        Some(secret()?)
    } else {
        read_secret(&install::home()?.join(SECRET))?
    };
    Ok(secret.map(|secret| blake3::derive_key(context, &secret)))
}

/// 32 random bytes, created once with mode 0600. A concurrent first use
/// keeps whichever file was linked first.
fn secret() -> Result<[u8; 32]> {
    let path = install::home()?.join(SECRET);
    if let Some(secret) = read_secret(&path)? {
        return Ok(secret);
    }
    let dir = path.parent().ok_or("missing key directory")?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("random bytes: {e}"))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    tmp.write_all(&bytes)
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    match tmp.persist_noclobber(&path) {
        Ok(_) => Ok(bytes),
        Err(e) if e.error.kind() == IoErrorKind::AlreadyExists => {
            read_secret(&path)?.ok_or_else(|| format!("{}: vanished", path.display()))
        }
        Err(e) => Err(format!("{}: {}", path.display(), e.error)),
    }
}

fn read_secret(path: &Path) -> Result<Option<[u8; 32]>> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == IoErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let invalid = || format!("{}: expected a file of exactly 32 bytes", path.display());
    if !meta.is_file() || meta.len() != 32 {
        return Err(invalid());
    }
    let raw = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    <[u8; 32]>::try_from(raw.as_slice())
        .map(Some)
        .map_err(|_| invalid())
}

/// The recent calls of one provider, in `~/.forge/plugins/status.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub last_call: Option<String>,
    pub last_success: Option<String>,
    /// The first failure of the current streak.
    pub failing_since: Option<String>,
    /// Consecutive failures; a success resets it.
    pub failures: u64,
    /// The error of the current streak.
    pub last_error: Option<CallError>,
}

impl Status {
    /// Record one call at `now`: a success ends the streak, a failure starts
    /// or extends it.
    fn update(&mut self, now: &str, error: Option<&CallError>) {
        self.last_call = Some(now.into());
        match error {
            None => {
                self.last_success = Some(now.into());
                self.failing_since = None;
                self.failures = 0;
                self.last_error = None;
            }
            Some(error) => {
                if self.failures == 0 || self.failing_since.is_none() {
                    self.failing_since = Some(now.into());
                }
                self.failures = self.failures.saturating_add(1);
                self.last_error = Some(error.clone());
            }
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct StatusFile {
    providers: BTreeMap<String, Status>,
}

fn status_path() -> Result<PathBuf> {
    Ok(install::home()?.join(STATUS))
}

/// The status file at `path`; a missing one has no statuses. An error starts
/// with the path.
fn read_status(path: &Path) -> Result<StatusFile> {
    let Some(raw) = read(path, STATUS_LIMIT)? else {
        return Ok(StatusFile::default());
    };
    serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", path.display()))
}

/// The status file at `path`; one that cannot be read starts fresh.
fn load_status(path: &Path) -> StatusFile {
    read_status(path).unwrap_or_default()
}

/// The status of every provider called so far, by name.
pub fn statuses() -> Result<BTreeMap<String, Status>> {
    Ok(load_status(&status_path()?).providers)
}

/// [`statuses`], but a status file that cannot be read is an error that
/// starts with its path.
pub fn readable_statuses() -> Result<BTreeMap<String, Status>> {
    Ok(read_status(&status_path()?)?.providers)
}

/// Record a call's outcome. Callers report a failure and go on: a status
/// that cannot be saved never fails a command.
pub fn record(name: &str, error: Option<&CallError>) -> Result<()> {
    record_in(&status_path()?, name, error, &workflow::now()?)
}

/// Read, update and atomically replace the status file while holding the
/// lock file next to it, so concurrent writers never lose each other's
/// updates. The lock goes with its process, so a crash leaves nothing to
/// clean up. The file is not synced: a status lost in a crash starts fresh,
/// and every call would otherwise wait for the disk.
fn record_in(path: &Path, name: &str, error: Option<&CallError>, now: &str) -> Result<()> {
    let dir = path.parent().ok_or("missing status directory")?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _lock = lock(&dir.join(STATUS_LOCK))?;
    let mut file = load_status(path);
    file.providers
        .entry(name.to_owned())
        .or_default()
        .update(now, error);
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    let raw = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
    writeln!(tmp, "{raw}").map_err(|e| e.to_string())?;
    tmp.persist(path)
        .map_err(|e| format!("{}: {}", path.display(), e.error))?;
    Ok(())
}

/// An exclusive lock on `path`, waiting at most [`LOCK_WAIT`] for another
/// holder. It is released when the file is dropped.
pub fn lock(path: &Path) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(POLL);
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

/// The checkout at `dir`; unlike [`Repo::open`] it needs no commit.
pub fn open(dir: &Path) -> Result<Repo> {
    Ok(Repo {
        root: Repo::root(dir)?,
        branch: String::new(),
    })
}

/// `forge plugins`: plugin commands on `PATH` and registered providers.
/// Read-only, except that `--check` records each call's status. Returns
/// whether every check passed.
pub fn run(dir: &Path, check: bool, action: Option<Action>, json: bool) -> Result<bool> {
    let repo = open(dir)?;
    let roots = roots(&repo)?;
    match action {
        Some(Action::Fingerprint { note }) => {
            print_fingerprint(&roots, &note, json)?;
            Ok(true)
        }
        None if check => run_checks(&repo, &roots, json),
        None => {
            show(&repo, &roots, json)?;
            Ok(true)
        }
    }
}

/// The registry as shown: path, presence, validity.
fn registry_view(loaded: &Result<Registry>) -> Result<(Value, String)> {
    let path = Registry::path()?;
    let present = path.try_exists().map_err(|e| e.to_string())?;
    let shown = printable(&path.to_string_lossy());
    let text = match loaded {
        Err(e) => format!("Registry {shown}: invalid: {}", printable(e)),
        Ok(_) if !present => format!("Registry {shown}: absent, no providers"),
        Ok(r) => format!(
            "Registry {shown}: {}",
            count(r.providers.len() as u64, "provider", "providers")
        ),
    };
    let value = json!({
        "path": path.to_string_lossy(),
        "present": present,
        "valid": loaded.is_ok(),
        "error": loaded.as_ref().err(),
    });
    Ok((value, text))
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn roots_text(roots: &[String]) -> String {
    if roots.is_empty() {
        "Root commits: none (no commits yet)".into()
    } else {
        format!("Root commits: {}", roots.join(", "))
    }
}

fn status_text(status: Option<&Status>) -> String {
    match status {
        None => "never called".into(),
        Some(s) if s.failures == 0 => format!(
            "ok, last success {}",
            printable(s.last_success.as_deref().unwrap_or("unknown"))
        ),
        Some(s) => format!(
            "failing since {}, {} in a row, last {}",
            printable(s.failing_since.as_deref().unwrap_or("unknown")),
            count(s.failures, "failure", "failures"),
            s.last_error
                .as_ref()
                .map_or("error unknown".into(), |e| printable(&e.to_string()))
        ),
    }
}

fn show(repo: &Repo, roots: &[String], json: bool) -> Result<()> {
    let loaded = Registry::load();
    let (registry, mut text) = registry_view(&loaded)?;
    text.push('\n');
    text.push_str(&roots_text(roots));
    text.push('\n');
    let statuses = statuses()?;
    let mut providers = vec![];
    if let Ok(registry) = &loaded {
        if !registry.providers.is_empty() {
            text.push_str("Providers:\n");
        }
        for p in &registry.providers {
            let executable = executable(Path::new(&p.program));
            let in_scope = p.applies(roots);
            let status = statuses.get(&p.name);
            let argv: Vec<String> = std::iter::once(&p.program)
                .chain(&p.args)
                .map(|a| printable(a))
                .collect();
            text.push_str(&format!(
                "  {} · {} · timeout {} s · budget {} bytes · {} · {}\n    {}\n",
                p.name,
                argv.join(" "),
                p.timeout,
                p.budget,
                if executable {
                    "executable"
                } else {
                    "not executable"
                },
                if in_scope { "in scope" } else { "not in scope" },
                status_text(status),
            ));
            providers.push(json!({
                "name": p.name,
                "program": p.program,
                "args": p.args,
                "repos": p.repos,
                "timeout": p.timeout,
                "budget": p.budget,
                "executable": executable,
                "in_scope": in_scope,
                "status": status,
            }));
        }
    }
    let builtins = builtins();
    let mut commands_json = vec![];
    let found = commands();
    if !found.is_empty() {
        text.push_str("Plugin commands on PATH:\n");
    }
    for (name, path) in found {
        let shadowed = builtins.contains(&name);
        text.push_str(&format!(
            "  {name} · {}{}\n",
            printable(&path),
            if shadowed {
                " · shadowed by the built-in command"
            } else {
                ""
            }
        ));
        commands_json.push(json!({"name": name, "path": path, "shadowed": shadowed}));
    }
    session::emit(
        json,
        json!({
            "registry": registry,
            "repo": repo.root.to_string_lossy(),
            "roots": roots,
            "providers": providers,
            "commands": commands_json,
        }),
        text.trim_end().to_owned(),
    );
    Ok(())
}

/// `--check`: call each provider in scope with a check request and record
/// its status. Fails when a check fails or the registry is malformed; a
/// status that cannot be saved is reported as `status_error` instead.
fn run_checks(repo: &Repo, roots: &[String], json: bool) -> Result<bool> {
    let loaded = Registry::load();
    let (registry, mut text) = registry_view(&loaded)?;
    text.push('\n');
    text.push_str(&roots_text(roots));
    text.push('\n');
    let mut ok = loaded.is_ok();
    let mut checks = vec![];
    let mut skipped = vec![];
    let mut status_error = None;
    if let Ok(registry) = &loaded {
        let scoped: Vec<&Provider> = registry.in_scope(roots).collect();
        skipped.extend(
            registry
                .providers
                .iter()
                .filter(|p| !p.applies(roots))
                .map(|p| p.name.clone()),
        );
        if scoped.is_empty() {
            text.push_str("No provider applies to this repository.\n");
        } else {
            let scanner = Scanner::open(roots)?;
            let request = Request {
                command: Purpose::Check,
                repo: repo
                    .root
                    .to_str()
                    .ok_or("checkout path is not UTF-8")?
                    .to_owned(),
                head: repo.rev("HEAD")?,
                tasks: vec![],
            };
            for (provider, result) in call_all(&scoped, &request, &scanner) {
                if let Err(e) = record(&provider.name, result.as_ref().err()) {
                    status_error.get_or_insert(e);
                }
                match result {
                    Ok(answer) => {
                        text.push_str(&format!(
                            "{}: ok, version {}\n",
                            provider.name,
                            printable(&answer.version)
                        ));
                        checks.push(json!({
                            "name": provider.name,
                            "ok": true,
                            "version": answer.version,
                        }));
                    }
                    Err(error) => {
                        ok = false;
                        text.push_str(&format!("{}: {error}\n", provider.name));
                        checks.push(json!({"name": provider.name, "ok": false, "error": error}));
                    }
                }
            }
        }
        if !skipped.is_empty() {
            text.push_str(&format!("Not in scope here: {}\n", skipped.join(", ")));
        }
        if let Some(e) = &status_error {
            text.push_str(&format!("Status not saved: {}\n", printable(e)));
        }
    }
    session::emit(
        json,
        json!({
            "registry": registry,
            "repo": repo.root.to_string_lossy(),
            "roots": roots,
            "checks": checks,
            "skipped": skipped,
            "ok": ok,
            "status_error": status_error,
        }),
        text.trim_end().to_owned(),
    );
    Ok(ok)
}

fn print_fingerprint(roots: &[String], note: &Path, json: bool) -> Result<()> {
    let key = key(roots)?;
    let raw = read(note, NOTE_LIMIT)?.ok_or_else(|| format!("{}: not found", note.display()))?;
    let value: Value =
        serde_json::from_str(&raw).map_err(|e| format!("{}: not JSON: {e}", note.display()))?;
    let fingerprint = fingerprint(&key, &value);
    session::emit(
        json,
        json!({"fingerprint": fingerprint, "roots": roots}),
        fingerprint.clone(),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn registry(body: &str) -> Result<Registry> {
        Registry::parse(body)
    }

    #[test]
    fn plugin_names_are_lowercase_words() {
        for name in ["hello", "a", "notes-2", "x-y-z", &"a".repeat(64)] {
            assert!(valid_name(name), "{name}");
        }
        for name in [
            "",
            "Hello",
            "2notes",
            "-x",
            "a_b",
            "a.b",
            "a/b",
            "../x",
            "a b",
            "hé",
            &"a".repeat(65),
        ] {
            assert!(!valid_name(name), "{name}");
        }
    }

    #[test]
    fn registries_parse_with_defaults() {
        let r = registry(&format!(
            "[context.notes]\ncommand = [\"/opt/notes\", \"context\", \"--fast\"]\nrepos = [\"{ROOT}\"]\n\
             [context.demo]\ncommand = [\"/opt/demo\"]\ntimeout = 60\nbudget = 256\n"
        ))
        .unwrap();
        assert_eq!(
            r.providers,
            [
                Provider {
                    name: "demo".into(),
                    program: "/opt/demo".into(),
                    args: vec![],
                    repos: vec![],
                    timeout: 60,
                    budget: 256,
                },
                Provider {
                    name: "notes".into(),
                    program: "/opt/notes".into(),
                    args: vec!["context".into(), "--fast".into()],
                    repos: vec![ROOT.into()],
                    timeout: 10,
                    budget: 8192,
                },
            ]
        );
        assert!(registry("").unwrap().providers.is_empty());
        assert!(registry("[context]\n").unwrap().providers.is_empty());
        let wide = "f".repeat(64);
        let r = registry(&format!(
            "[context.a]\ncommand = [\"/a\"]\nrepos = [\"{wide}\"]\nbudget = 65536\ntimeout = 1\n"
        ))
        .unwrap();
        assert_eq!(r.providers[0].repos, [wide]);
    }

    #[test]
    fn malformed_registries_fail() {
        for (body, needle) in [
            ("[context.a]\ncommand = [\"notes\"]\n", "absolute"),
            ("[context.a]\ncommand = [\"./notes\"]\n", "absolute"),
            ("[context.a]\ncommand = [\"\"]\n", "absolute"),
            ("[context.a]\ncommand = []\n", "empty"),
            ("[context.a]\ncommand = [\"/a\", \"x\\u0000y\"]\n", "NUL"),
            (
                "[context.a]\ncommand = [\"/a\"]\nrepos = [\"abc\"]\n",
                "root commit",
            ),
            (
                &format!(
                    "[context.a]\ncommand = [\"/a\"]\nrepos = [\"{}\"]\n",
                    ROOT.to_uppercase()
                ),
                "root commit",
            ),
            (
                &format!(
                    "[context.a]\ncommand = [\"/a\"]\nrepos = [\"{}g\"]\n",
                    &ROOT[..39]
                ),
                "root commit",
            ),
            ("[context.a]\ncommand = [\"/a\"]\ntimeout = 0\n", "timeout"),
            ("[context.a]\ncommand = [\"/a\"]\ntimeout = 61\n", "timeout"),
            ("[context.a]\ncommand = [\"/a\"]\ntimeout = -1\n", ""),
            ("[context.a]\ncommand = [\"/a\"]\nbudget = 255\n", "budget"),
            (
                "[context.a]\ncommand = [\"/a\"]\nbudget = 65537\n",
                "budget",
            ),
            (
                "[context.a]\ncommand = [\"/a\"]\nshell = true\n",
                "unknown field",
            ),
            ("[other]\nx = 1\n", "unknown field"),
            ("[context.a]\nrepos = []\n", "command"),
            (
                "[context.\"bad name\"]\ncommand = [\"/a\"]\n",
                "invalid identifier",
            ),
            ("[context.a]\ncommand = \"/a\"\n", "line 2"),
            ("not toml", "line 1"),
            (
                "[context.registry]\ncommand = [\"/a\"]\n",
                "context.registry: the name \"registry\" is reserved",
            ),
        ] {
            let error = registry(body).unwrap_err();
            assert!(error.contains(needle), "{body:?}: {error}");
            assert!(!error.contains('\n'), "{error}");
        }
    }

    #[test]
    fn registry_files_are_small_and_optional() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins.toml");
        assert!(Registry::load_from(&path).unwrap().providers.is_empty());
        let entry = "[context.a]\ncommand = [\"/a\"]\n";
        fs::write(&path, entry).unwrap();
        assert_eq!(Registry::load_from(&path).unwrap().providers.len(), 1);
        let padding = "#".repeat(REGISTRY_LIMIT);
        fs::write(&path, format!("{entry}{padding}\n")).unwrap();
        assert!(
            Registry::load_from(&path)
                .unwrap_err()
                .contains("larger than 64 KiB")
        );
        fs::write(&path, "[context.a]\ncommand = [\"a\"]\n").unwrap();
        let error = Registry::load_from(&path).unwrap_err();
        assert!(error.starts_with(&path.display().to_string()), "{error}");
    }

    #[test]
    fn providers_apply_only_to_listed_roots() {
        let r = registry(&format!(
            "[context.scoped]\ncommand = [\"/a\"]\nrepos = [\"{ROOT}\"]\n\
             [context.empty]\ncommand = [\"/a\"]\nrepos = []\n\
             [context.missing]\ncommand = [\"/a\"]\n"
        ))
        .unwrap();
        let other = "f".repeat(40);
        let names = |roots: &[String]| -> Vec<String> {
            r.in_scope(roots).map(|p| p.name.clone()).collect()
        };
        assert_eq!(names(&[ROOT.into()]), ["scoped"]);
        assert_eq!(names(&[other.clone(), ROOT.into()]), ["scoped"]);
        assert!(names(&[other]).is_empty());
        assert!(names(&[]).is_empty());
    }

    fn keys(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|k| (*k).to_owned()).collect()
    }

    #[test]
    fn answers_follow_the_protocol() {
        let requested = keys(&["demo/T1", "demo/T2"]);
        let ok = answer(
            br#"{"protocol":1,"version":"1.2.0","tasks":{"demo/T1":[{"b":1,"a":2},"text",3]}}"#,
            &requested,
        )
        .unwrap();
        assert_eq!(ok.version, "1.2.0");
        assert_eq!(ok.tasks.len(), 1);
        assert_eq!(ok.tasks["demo/T1"].len(), 3);
        // Object keys keep their order for the fingerprint.
        assert_eq!(ok.tasks["demo/T1"][0].to_string(), r#"{"b":1,"a":2}"#);
        let empty = answer(br#"{"protocol":1,"version":"x","tasks":{}}"#, &keys(&[])).unwrap();
        assert!(empty.tasks.is_empty());

        let long = format!(
            r#"{{"protocol":1,"version":"{}","tasks":{{}}}}"#,
            "v".repeat(65)
        );
        for (raw, kind, needle) in [
            ("not json", ErrorKind::Invalid, "not JSON"),
            ("", ErrorKind::Invalid, "not JSON"),
            ("[]", ErrorKind::Protocol, "not a JSON object"),
            (
                r#"{"protocol":2,"version":"1","tasks":{}}"#,
                ErrorKind::Protocol,
                "protocol 1",
            ),
            (
                r#"{"protocol":"1","version":"1","tasks":{}}"#,
                ErrorKind::Protocol,
                "protocol 1",
            ),
            (
                r#"{"version":"1","tasks":{}}"#,
                ErrorKind::Protocol,
                "protocol 1",
            ),
            (
                r#"{"protocol":1,"tasks":{}}"#,
                ErrorKind::Protocol,
                "version",
            ),
            (
                r#"{"protocol":1,"version":"","tasks":{}}"#,
                ErrorKind::Protocol,
                "version",
            ),
            (
                r#"{"protocol":1,"version":7,"tasks":{}}"#,
                ErrorKind::Protocol,
                "version",
            ),
            (
                r#"{"protocol":1,"version":"a\nb","tasks":{}}"#,
                ErrorKind::Protocol,
                "version",
            ),
            (long.as_str(), ErrorKind::Protocol, "version"),
            (
                r#"{"protocol":1,"version":"1","tasks":{},"extra":true}"#,
                ErrorKind::Protocol,
                "unknown key \"extra\"",
            ),
            (
                r#"{"protocol":1,"version":"1"}"#,
                ErrorKind::Protocol,
                "tasks",
            ),
            (
                r#"{"protocol":1,"version":"1","tasks":[]}"#,
                ErrorKind::Protocol,
                "tasks",
            ),
            (
                r#"{"protocol":1,"version":"1","tasks":{"demo/T9":[]}}"#,
                ErrorKind::Protocol,
                "unknown task \"demo/T9\"",
            ),
            (
                r#"{"protocol":1,"version":"1","tasks":{"demo/T1":"note"}}"#,
                ErrorKind::Protocol,
                "not an array",
            ),
        ] {
            let (got, message) = answer(raw.as_bytes(), &requested).unwrap_err();
            assert_eq!(got, kind, "{raw}");
            assert!(message.contains(needle), "{raw}: {message}");
        }
    }

    #[test]
    fn error_messages_are_short_and_escaped() {
        let message = with_stderr("exit code 2", b"\n  first \x1b[31m\nsecond\n");
        let e = CallError::new(ErrorKind::Exit, &message);
        assert_eq!(e.message, "exit code 2 (stderr: first \\u{1b}[31m)");
        assert_eq!(
            e.to_string(),
            "exit: exit code 2 (stderr: first \\u{1b}[31m)"
        );
        let e = CallError::new(ErrorKind::Timeout, &with_stderr("no answer", &[b'x'; 500]));
        assert_eq!(e.message.chars().count(), MESSAGE_LIMIT);
        assert_eq!(with_stderr("base", b" \n"), "base");
    }

    #[test]
    fn fingerprints_depend_on_secret_roots_and_note() {
        let secret = [7u8; 32];
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let key = derive(&secret, &[a.clone(), b.clone()]);
        // Sorted, so the order of the roots does not matter.
        assert_eq!(key, derive(&secret, &[b.clone(), a.clone()]));
        assert_ne!(key, derive(&secret, std::slice::from_ref(&a)));
        assert_ne!(key, derive(&[8u8; 32], &[a.clone(), b.clone()]));
        let note = json!({"text": "hello"});
        let print = fingerprint(&key, &note);
        assert_eq!(print.len(), 32);
        assert!(print.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(print, fingerprint(&key, &json!({"text": "hello"})));
        assert_ne!(print, fingerprint(&key, &json!({"text": "hello!"})));
        assert_ne!(print, fingerprint(&derive(&secret, &[a]), &note));
        // The documented derivation, step by step.
        let mut material = secret.to_vec();
        material.extend_from_slice(format!("{}\n{}", "a".repeat(40), b).as_bytes());
        let expected = blake3::derive_key("forge plugin fingerprint v1", &material);
        assert_eq!(key, expected);
        let hash = blake3::keyed_hash(&expected, br#"{"text":"hello"}"#);
        assert_eq!(print, hash.to_hex()[..32]);
    }

    #[test]
    fn status_tracks_failure_streaks() {
        let timeout = CallError::new(ErrorKind::Timeout, "no answer within 1 s");
        let exit = CallError::new(ErrorKind::Exit, "exit code 2");
        let mut s = Status::default();
        s.update("t1", Some(&timeout));
        assert_eq!(s.failures, 1);
        assert_eq!(s.failing_since.as_deref(), Some("t1"));
        assert_eq!(s.last_success, None);
        s.update("t2", Some(&exit));
        assert_eq!(s.failures, 2);
        assert_eq!(s.failing_since.as_deref(), Some("t1"));
        assert_eq!(s.last_call.as_deref(), Some("t2"));
        assert_eq!(s.last_error, Some(exit.clone()));
        s.update("t3", None);
        assert_eq!(
            s,
            Status {
                last_call: Some("t3".into()),
                last_success: Some("t3".into()),
                failing_since: None,
                failures: 0,
                last_error: None,
            }
        );
        s.update("t4", Some(&exit));
        assert_eq!(s.failures, 1);
        assert_eq!(s.failing_since.as_deref(), Some("t4"));
        assert_eq!(s.last_success.as_deref(), Some("t3"));
    }

    #[test]
    fn status_files_tolerate_damage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status.json");
        assert!(load_status(&path).providers.is_empty());
        assert!(read_status(&path).unwrap().providers.is_empty());
        for (damage, needle) in [
            ("{not json".to_owned(), "key must be a string"),
            (" ".repeat(STATUS_LIMIT + 1), "larger than 1024 KiB"),
        ] {
            fs::write(&path, damage).unwrap();
            assert!(load_status(&path).providers.is_empty());
            let error = read_status(&path).map(|_| ()).unwrap_err();
            let rest = error.strip_prefix(&format!("{}: ", path.display()));
            assert!(rest.is_some_and(|e| e.starts_with(needle)), "{error}");
        }
        fs::write(
            &path,
            r#"{"providers":{"notes":{"failures":2,"failing_since":"t1"}}}"#,
        )
        .unwrap();
        assert_eq!(load_status(&path).providers["notes"].failures, 2);
    }

    #[test]
    fn requests_carry_the_protocol_and_tasks() {
        let request = Request {
            command: Purpose::Check,
            repo: "/repo".into(),
            head: ROOT.into(),
            tasks: vec![TaskRef {
                session: "demo".into(),
                task: "T1".into(),
                role: "implementer".into(),
                owns: vec!["src/a.rs".into()],
            }],
        };
        assert_eq!(
            request.body(),
            json!({"protocol":1,"command":"check","repo":"/repo","head":ROOT,
                   "tasks":[{"session":"demo","task":"T1","role":"implementer","owns":["src/a.rs"]}]})
        );
        assert_eq!(request.tasks[0].key(), "demo/T1");
        for (command, name) in [(Purpose::Execute, "execute"), (Purpose::Handoff, "handoff")] {
            let request = Request {
                command,
                ..request.clone()
            };
            assert_eq!(request.body()["command"], name);
        }
    }

    /// A note whose compact JSON is exactly `bytes` long, tagged so kept
    /// notes can be told apart.
    fn note(tag: char, bytes: usize) -> Value {
        let note = json!(format!("{tag}{}", "x".repeat(bytes - 3)));
        assert_eq!(size(&note), bytes);
        note
    }

    fn answered(list: &[(&str, usize, &[Value])]) -> BTreeMap<String, (usize, Vec<Value>)> {
        list.iter()
            .map(|(name, budget, notes)| ((*name).to_owned(), (*budget, notes.to_vec())))
            .collect()
    }

    fn mark(kept: usize, dropped: usize) -> Trim {
        Trim { kept, dropped }
    }

    #[test]
    fn trimming_keeps_whole_notes_within_each_provider_budget() {
        let (a, b, c, d) = (
            note('a', 100),
            note('b', 100),
            note('c', 100),
            note('d', 10),
        );
        // 200 bytes fit 256; the third note would pass it, and the small
        // fourth never jumps ahead of it.
        let notes = [a.clone(), b.clone(), c.clone(), d];
        let delivery = trim(&answered(&[("notes", 256, &notes)]), 0);
        assert_eq!(delivery.plugins["notes"], [a.clone(), b.clone()]);
        assert_eq!(delivery.plugins_truncated["notes"], mark(2, 2));
        assert!(delivery.plugin_errors.is_empty());

        // A budget met exactly keeps everything and earns no mark.
        let exact = [note('a', 128), note('b', 128)];
        let delivery = trim(&answered(&[("notes", 256, &exact)]), 0);
        assert_eq!(delivery.plugins["notes"], exact);
        assert!(delivery.plugins_truncated.is_empty());

        // A first note larger than the budget leaves only the mark.
        let delivery = trim(&answered(&[("notes", 256, &[note('a', 300), c])]), 0);
        assert!(delivery.plugins.is_empty());
        assert_eq!(delivery.plugins_truncated["notes"], mark(0, 2));

        // No notes, no entry.
        assert_eq!(
            trim(&answered(&[("notes", 256, &[])]), 0),
            Delivery::default()
        );
    }

    #[test]
    fn trimming_fits_the_packet_total_in_name_order() {
        let first = [note('a', 200), note('b', 200)];
        let second = [note('c', 150), note('d', 50)];
        // Listed in reverse: name order decides, not the order given.
        let both = answered(&[("zeta", 8192, &second), ("alpha", 8192, &first)]);

        // `0` disables the packet limit.
        let all = trim(&both, 0);
        assert_eq!(all.plugins["alpha"], first);
        assert_eq!(all.plugins["zeta"], second);
        assert!(all.plugins_truncated.is_empty());

        // Exactly the packet total fits.
        assert!(trim(&both, 600).plugins_truncated.is_empty());

        // alpha fills first; zeta keeps what still fits, whole.
        let cut = trim(&both, 580);
        assert_eq!(cut.plugins["alpha"], first);
        assert_eq!(cut.plugins["zeta"], second[..1]);
        assert_eq!(
            cut.plugins_truncated,
            BTreeMap::from([("zeta".to_owned(), mark(1, 1))])
        );

        // alpha alone passes the packet: it keeps its first note, zeta none.
        let cut = trim(&both, 300);
        assert_eq!(cut.plugins["alpha"], first[..1]);
        assert!(!cut.plugins.contains_key("zeta"));
        assert_eq!(
            cut.plugins_truncated,
            BTreeMap::from([
                ("alpha".to_owned(), mark(1, 1)),
                ("zeta".to_owned(), mark(0, 2)),
            ])
        );
    }

    #[test]
    fn the_first_note_that_does_not_fit_ends_the_packet() {
        // zeta's small note would fit the room alpha leaves, but alpha's
        // second note ended the packet.
        let delivery = trim(
            &answered(&[
                ("alpha", 8192, &[note('a', 100), note('b', 300)]),
                ("zeta", 8192, &[note('c', 10)]),
            ]),
            200,
        );
        assert_eq!(delivery.plugins.keys().collect::<Vec<_>>(), ["alpha"]);
        assert_eq!(delivery.plugins_truncated["alpha"], mark(1, 1));
        assert_eq!(delivery.plugins_truncated["zeta"], mark(0, 1));
    }

    #[test]
    fn both_budgets_apply_and_mark_every_provider_that_lost_notes() {
        // Step 1 trims alpha to 200 bytes by its own budget; step 2 counts
        // only those toward the packet, and zeta's note no longer fits.
        let delivery = trim(
            &answered(&[
                (
                    "alpha",
                    256,
                    &[note('a', 100), note('b', 100), note('c', 100)],
                ),
                ("zeta", 8192, &[note('d', 100)]),
            ]),
            250,
        );
        assert_eq!(delivery.plugins["alpha"], [note('a', 100), note('b', 100)]);
        assert_eq!(delivery.plugins_truncated["alpha"], mark(2, 1));
        assert_eq!(delivery.plugins_truncated["zeta"], mark(0, 1));
        assert_eq!(
            json!(delivery.plugins_truncated),
            json!({"alpha":{"kept":2,"dropped":1},"zeta":{"kept":0,"dropped":1}})
        );
    }

    #[test]
    fn deliveries_add_only_present_fields() {
        let mut row = json!({"task": "T1"});
        Delivery::default().attach(&mut row);
        assert_eq!(row, json!({"task": "T1"}));
        assert_eq!(json!(Delivery::default()), json!({}));

        let error = CallError::new(ErrorKind::Exit, "exit code 1");
        let collected = Collected {
            notes: BTreeMap::from([(
                "demo/T1".to_owned(),
                answered(&[("notes", 8192, &[json!({"text": "hello"})])]),
            )]),
            errors: BTreeMap::from([("broken".to_owned(), error)]),
            ..Collected::new(Purpose::Execute)
        };
        assert!(!collected.is_empty());
        collected.delivery("demo/T1", 0).attach(&mut row);
        assert_eq!(
            row,
            json!({"task": "T1", "plugins": {"notes": [{"text": "hello"}]},
                   "plugin_errors": {"broken": {"kind": "exit", "message": "exit code 1"}}})
        );
        // An error reaches every task of the call, notes only their own.
        assert_eq!(
            json!(collected.delivery("demo/T2", 0)),
            json!({"plugin_errors": {"broken": {"kind": "exit", "message": "exit code 1"}}})
        );
        assert!(Collected::new(Purpose::Handoff).is_empty());
        assert_eq!(
            json!(CallError::registry("bad\nfile")),
            json!({"kind": "registry", "message": "bad\\nfile"})
        );
    }

    #[test]
    fn concurrent_status_writers_keep_every_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins/status.json");
        let error = CallError::new(ErrorKind::Timeout, "no answer within 1 s");
        let writers: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                let error = error.clone();
                thread::spawn(move || {
                    for round in 0..5 {
                        let failed = (i % 2 == 1).then_some(&error);
                        record_in(&path, &format!("p{i}"), failed, &format!("t{round}")).unwrap();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let file = load_status(&path);
        assert_eq!(file.providers.len(), 8);
        for (name, status) in &file.providers {
            let odd = name.trim_start_matches('p').parse::<u32>().unwrap() % 2 == 1;
            assert_eq!(status.failures, if odd { 5 } else { 0 }, "{name}");
            assert_eq!(status.last_call.as_deref(), Some("t4"), "{name}");
        }

        // An unwritable status is an error for the caller to report.
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, "a file").unwrap();
        assert!(record_in(&blocked.join("status.json"), "p0", None, "t").is_err());
    }

    const PRINT: &str = "0123456789abcdef0123456789abcdef";

    fn delivered(provider: &str, notes: usize) -> Record {
        Record {
            provider: provider.into(),
            version: Some("1.0.0".into()),
            bytes: notes * 10,
            kept: notes,
            dropped: 0,
            error: None,
            fingerprints: vec![PRINT.into(); notes.min(FINGERPRINT_LIMIT)],
        }
    }

    fn failed(provider: &str, kind: ErrorKind) -> Record {
        Record {
            provider: provider.into(),
            version: None,
            bytes: 0,
            kept: 0,
            dropped: 0,
            error: Some(kind),
            fingerprints: vec![],
        }
    }

    /// What FORGE itself writes, beyond the form replay demands.
    fn written(record: &Record) {
        let exact = record.kept.min(FINGERPRINT_LIMIT);
        assert_eq!(record.fingerprints.len(), exact, "{record:?}");
        assert_eq!(record.kept == 0, record.bytes == 0, "{record:?}");
        assert_ne!(
            record.version.is_some(),
            record.error.is_some(),
            "{record:?}"
        );
        if record.error.is_some() {
            assert_eq!((record.bytes, record.kept, record.dropped), (0, 0, 0));
        }
        let registry = record.error == Some(ErrorKind::Registry);
        assert_eq!(record.provider == REGISTRY_ERROR, registry, "{record:?}");
        record.check().unwrap();
    }

    #[test]
    fn records_are_checked_for_their_form_only() {
        // What another release might write still reads: other counts, and
        // combinations this one never produces.
        for good in [
            delivered("notes", 2),
            delivered("notes", 100),
            Record {
                fingerprints: vec![PRINT.into(); 100],
                ..delivered("notes", 100)
            },
            Record {
                fingerprints: vec![],
                ..delivered("notes", 3)
            },
            Record {
                bytes: 0,
                ..delivered("notes", 1)
            },
            Record {
                dropped: 3,
                ..failed("broken", ErrorKind::Exit)
            },
            Record {
                version: None,
                ..delivered("notes", 1)
            },
            Record {
                error: Some(ErrorKind::Exit),
                ..delivered("registry", 1)
            },
            failed("registry", ErrorKind::Registry),
        ] {
            good.check().unwrap();
        }
        for (bad, needle) in [
            (delivered("bad name", 1), "provider"),
            (delivered(&"a".repeat(97), 1), "provider"),
            (
                Record {
                    version: Some("x".repeat(65)),
                    ..delivered("notes", 1)
                },
                "version",
            ),
            (
                Record {
                    version: Some("1\n2".into()),
                    ..delivered("notes", 1)
                },
                "version",
            ),
            (
                Record {
                    fingerprints: vec![PRINT.into(); 2],
                    ..delivered("notes", 1)
                },
                "more fingerprints",
            ),
            (
                Record {
                    fingerprints: vec![PRINT.to_uppercase()],
                    ..delivered("notes", 1)
                },
                "lowercase hex",
            ),
            (
                Record {
                    fingerprints: vec![PRINT[..31].into()],
                    ..delivered("notes", 1)
                },
                "lowercase hex",
            ),
        ] {
            let error = bad.check().unwrap_err();
            assert!(error.contains(needle), "{bad:?}: {error}");
        }
        // Unknown fields are rejected.
        let raw = r#"{"provider":"notes","version":"1","bytes":1,"kept":1,"dropped":0,"fingerprints":["0123456789abcdef0123456789abcdef"],"note":"x"}"#;
        assert!(serde_json::from_str::<Record>(raw).is_err());
    }

    #[test]
    fn records_describe_each_provider_of_a_packet_without_contents() {
        let mut collected = Collected::new(Purpose::Execute);
        collected.versions.insert("alpha".into(), "1.0.0".into());
        collected.versions.insert("beta".into(), "2.0.0".into());
        collected.versions.insert("gamma".into(), "3.0.0".into());
        collected.versions.insert("held".into(), "4.0.0".into());
        let many: Vec<Value> = (0..70).map(|n| json!(n)).collect();
        let delivery = Delivery {
            plugins: BTreeMap::from([
                (
                    "alpha".to_owned(),
                    vec![json!({"text": "secret"}), json!("b")],
                ),
                ("gamma".to_owned(), many.clone()),
            ]),
            plugins_truncated: BTreeMap::from([
                (
                    "alpha".to_owned(),
                    Trim {
                        kept: 2,
                        dropped: 1,
                    },
                ),
                (
                    "beta".to_owned(),
                    Trim {
                        kept: 0,
                        dropped: 4,
                    },
                ),
            ]),
            plugins_withheld: BTreeMap::from([(
                "held".to_owned(),
                Withheld {
                    count: 1,
                    rules: BTreeSet::from(["jwt"]),
                },
            )]),
            plugin_errors: BTreeMap::from([(
                "broken".to_owned(),
                CallError::new(ErrorKind::Timeout, "no answer within 1 s"),
            )]),
        };
        let key = [9u8; 32];
        let records = collected.records(&delivery, Some(&key));
        let names: Vec<&str> = records.iter().map(|r| r.provider.as_str()).collect();
        assert_eq!(names, ["alpha", "beta", "broken", "gamma", "held"]);
        assert_eq!(
            records[0],
            Record {
                provider: "alpha".into(),
                version: Some("1.0.0".into()),
                bytes: r#"{"text":"secret"}"#.len() + 3,
                kept: 2,
                dropped: 1,
                error: None,
                fingerprints: vec![
                    fingerprint(&key, &json!({"text": "secret"})),
                    fingerprint(&key, &json!("b")),
                ],
            }
        );
        assert_eq!(
            records[1],
            Record {
                dropped: 4,
                version: Some("2.0.0".into()),
                ..delivered("beta", 0)
            }
        );
        assert_eq!(records[2], failed("broken", ErrorKind::Timeout));
        // Past the limit, `kept` still counts every note.
        assert_eq!(records[3].kept, 70);
        assert_eq!(records[3].fingerprints.len(), FINGERPRINT_LIMIT);
        // The packet names the provider, and the record that it delivered nothing.
        assert_eq!(
            records[4],
            Record {
                version: Some("4.0.0".into()),
                ..delivered("held", 0)
            }
        );
        records.iter().for_each(written);
        // Neither a note nor an error message reaches a record.
        let raw = json!(records).to_string();
        assert!(
            !raw.contains("secret") && !raw.contains("no answer"),
            "{raw}"
        );

        let mut registry = Collected::new(Purpose::Handoff);
        registry
            .errors
            .insert(REGISTRY_ERROR.into(), CallError::registry("bad file"));
        let delivery = registry.delivery("demo/T1", 0);
        let records = registry.records(&delivery, None);
        assert_eq!(records, [failed("registry", ErrorKind::Registry)]);
        records.iter().for_each(written);
    }

    fn entry(at: u64, command: Purpose, request: Option<&str>, records: Vec<Record>) -> LogEntry {
        LogEntry {
            at,
            command,
            request_id: request.map(str::to_owned),
            session: "demo".into(),
            task: "T1".into(),
            role: "implementer".into(),
            round: 0,
            records,
        }
    }

    fn wanted<'a>(round: u64, request: Option<&'a str>) -> Wanted<'a> {
        Wanted {
            session: "demo",
            task: "T1",
            role: "implementer",
            round,
            request_id: request,
        }
    }

    #[test]
    fn events_take_the_deliveries_of_their_request_or_round() {
        let reply = entry(1, Purpose::Execute, Some("r1"), vec![delivered("a", 1)]);
        let sibling = entry(1, Purpose::Execute, Some("r2"), vec![delivered("a", 1)]);
        let handoff = entry(1, Purpose::Handoff, None, vec![delivered("a", 1)]);
        // An execute reply: its own request and the handoff rows of its round.
        assert!(reply.matches(&wanted(0, Some("r1"))));
        assert!(handoff.matches(&wanted(0, Some("r1"))));
        assert!(!sibling.matches(&wanted(0, Some("r1"))));
        // A manual command: every entry of its round, whatever emitted it.
        for any in [&reply, &sibling, &handoff] {
            assert!(any.matches(&wanted(0, None)));
        }
        // After a release, or a submission of any revision, the round moves
        // on: a new owner or a revision submitted again finds nothing older.
        for round in [1, 2] {
            assert!(!handoff.matches(&wanted(round, None)));
            assert!(!handoff.matches(&wanted(round, Some("r3"))));
        }
        let third = LogEntry {
            round: 2,
            ..handoff.clone()
        };
        assert!(third.matches(&wanted(2, None)));
        // A second review of the same submission lists its round again.
        let reviewer = LogEntry {
            role: "reviewer".into(),
            round: 1,
            ..handoff.clone()
        };
        let review = Wanted {
            role: "reviewer",
            ..wanted(1, None)
        };
        assert!(reviewer.matches(&review) && reviewer.matches(&review));
        for other in [
            LogEntry {
                task: "T2".into(),
                ..handoff.clone()
            },
            LogEntry {
                role: "reviewer".into(),
                ..handoff.clone()
            },
            LogEntry {
                session: "other".into(),
                ..handoff.clone()
            },
        ] {
            assert!(!other.matches(&wanted(0, None)));
        }
        let later = LogEntry {
            at: 9,
            ..reply.clone()
        };
        assert!(reply.key() == later.key());
        assert!(reply.key() != third.key() && reply.key() != handoff.key());
    }

    #[test]
    fn contexts_record_each_distinct_delivery_once_newest_first_within_the_limit() {
        let (a, b) = (delivered("a", 1), delivered("b", 1));
        let entries = [
            entry(1, Purpose::Execute, Some("r"), vec![a.clone()]),
            entry(2, Purpose::Execute, Some("r"), vec![b.clone()]),
            entry(3, Purpose::Execute, Some("r"), vec![a.clone()]),
        ];
        // `a` was delivered again last, so it comes last.
        let context = select(entries.iter());
        assert_eq!(context.records, Some(vec![b.clone(), a.clone()]));
        assert_eq!(context.omitted, None);
        assert_eq!(select([].iter()), Context::default());

        // Many distinct deliveries: the newest fit, the rest is counted.
        let many: Vec<LogEntry> = (0..400)
            .map(|n| {
                let record = Record {
                    bytes: n + 1,
                    ..delivered("notes", 1)
                };
                entry(n as u64, Purpose::Execute, Some("r"), vec![record])
            })
            .collect();
        let context = select(many.iter());
        let records = context.records.unwrap();
        let omitted = context.omitted.unwrap();
        assert_eq!(records.len() + omitted, 400);
        assert!(json!(records).to_string().len() <= CONTEXT_LIMIT);
        assert_eq!(records.last().unwrap().bytes, 400);
        assert_eq!(records[0].bytes, omitted + 1);
        // The largest record still fits many times over.
        let widest = Record {
            provider: "a".repeat(96),
            version: Some("\"".repeat(64)),
            bytes: usize::MAX,
            kept: usize::MAX,
            dropped: usize::MAX,
            error: None,
            fingerprints: vec![PRINT.into(); FINGERPRINT_LIMIT],
        };
        assert!(3 * json!(widest).to_string().len() < CONTEXT_LIMIT);
    }

    fn test_log(dir: &Path) -> Log {
        Log::at(dir.join("deliveries/repo.jsonl"))
    }

    #[test]
    fn logs_prune_old_and_repeated_entries_and_skip_damage() {
        let dir = tempfile::tempdir().unwrap();
        let log = test_log(dir.path());
        let day = 24 * 60 * 60;
        assert!(log.read(day).unwrap().is_empty());
        let old = entry(0, Purpose::Execute, Some("r0"), vec![delivered("a", 1)]);
        let first = entry(day, Purpose::Execute, Some("r1"), vec![delivered("a", 1)]);
        log.append(vec![old.clone(), first.clone()], day).unwrap();
        assert_eq!(log.read(day).unwrap(), [old.clone(), first.clone()]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&log.path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Damaged and invalid lines are skipped, never fatal.
        let invalid = LogEntry {
            records: vec![Record {
                fingerprints: vec!["not hex".into()],
                ..delivered("a", 1)
            }],
            ..first.clone()
        };
        let mut raw = fs::read_to_string(&log.path).unwrap();
        raw.push_str("{not json\n\n");
        raw.push_str(&format!("{}\n", serde_json::to_string(&invalid).unwrap()));
        // An entry dated far ahead, as after a clock jump, is skipped too.
        let ahead = LogEntry {
            at: u64::MAX,
            ..first.clone()
        };
        raw.push_str(&format!("{}\n", serde_json::to_string(&ahead).unwrap()));
        fs::write(&log.path, raw).unwrap();
        assert_eq!(log.read(day).unwrap(), [old.clone(), first.clone()]);

        // Thirty days later the first entry is no longer read, and the next
        // write drops it; a repeated delivery moves to the end with its new
        // time instead of being duplicated.
        let between = LOG_DAYS * day + day / 2;
        assert_eq!(log.read(between).unwrap(), std::slice::from_ref(&first));
        let now = LOG_DAYS * day + day + 1;
        let again = LogEntry {
            at: now,
            ..first.clone()
        };
        let other = entry(now, Purpose::Handoff, None, vec![delivered("b", 2)]);
        log.append(vec![other.clone(), again.clone()], now).unwrap();
        assert_eq!(log.read(now).unwrap(), [other, again]);
        assert!(!fs::read_to_string(&log.path).unwrap().contains("{not json"));
    }

    #[test]
    fn logs_keep_their_newest_part_within_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = test_log(dir.path());
        let entries: Vec<LogEntry> = (0..20)
            .map(|n| {
                entry(
                    100 + n,
                    Purpose::Execute,
                    Some(&format!("r{n}")),
                    vec![delivered("a", 1)],
                )
            })
            .collect();
        log.append(entries.clone(), 200).unwrap();
        let line = serde_json::to_string(&entries[0]).unwrap().len() + 1;
        // A smaller limit reads only the newest lines, skipping a cut one.
        log.limit = line * 5 + line / 2;
        let tail = log.read(200).unwrap();
        assert_eq!(tail, entries[15..]);
        // A write shrinks the file to the limit, oldest first.
        log.append(vec![], 200).unwrap();
        assert!(fs::metadata(&log.path).unwrap().len() as usize <= log.limit);
        assert_eq!(log.read(200).unwrap(), entries[15..]);
    }

    #[test]
    fn concurrent_log_writers_keep_every_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_owned();
        let writers: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                thread::spawn(move || {
                    let log = test_log(&path);
                    for round in 0..5 {
                        let request = format!("r{i}-{round}");
                        let entry =
                            entry(1, Purpose::Execute, Some(&request), vec![delivered("a", 1)]);
                        log.append(vec![entry], 1).unwrap();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        assert_eq!(test_log(&path).read(1).unwrap().len(), 40);
        // A log that cannot be written is an error for the caller to report.
        let blocked = Log::at(dir.path().join("deliveries/repo.jsonl/inner.jsonl"));
        assert!(blocked.append(vec![], 1).is_err());
    }

    fn write_log(path: &Path, entries: &[LogEntry]) {
        let lines: String = entries
            .iter()
            .map(|e| format!("{}\n", serde_json::to_string(e).unwrap()))
            .collect();
        fs::write(path, lines).unwrap();
    }

    #[test]
    fn other_repositories_logs_never_compute_the_placement() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("deliveries");
        let now = 100 * 24 * 60 * 60;
        let placed = |_: &Path| -> Result<Log> { panic!("placement computed") };
        let want = wanted(0, None);
        // Without a home, or before any log exists, nothing is looked at.
        assert_eq!(context_in(None, now, placed, &want), Context::default());
        log_in(None, now, placed, &Collected::new(Purpose::Execute), &[]);
        assert_eq!(
            context_in(Some(&dir), now, placed, &want),
            Context::default()
        );

        // Another repository's log without a match, one whose only match
        // is older than thirty days, a damaged one and other files.
        fs::create_dir_all(&dir).unwrap();
        let elsewhere = LogEntry {
            session: "other".into(),
            ..entry(now, Purpose::Handoff, None, vec![delivered("a", 1)])
        };
        write_log(&dir.join("git-other.jsonl"), &[elsewhere]);
        let stale = entry(0, Purpose::Handoff, None, vec![delivered("a", 1)]);
        write_log(&dir.join("git-stale.jsonl"), &[stale]);
        fs::write(dir.join("git-damaged.jsonl"), "{damaged\n\u{0}\n").unwrap();
        fs::write(dir.join("git-other.lock"), "").unwrap();
        assert_eq!(
            context_in(Some(&dir), now, placed, &want),
            Context::default()
        );
    }

    #[test]
    fn only_this_repositorys_log_records_once_a_candidate_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("deliveries");
        fs::create_dir_all(&dir).unwrap();
        let now = 1000;
        let want = wanted(0, None);
        let ours = dir.join("git-ours.jsonl");
        let called = std::cell::Cell::new(0);
        let own = |_: &Path| {
            called.set(called.get() + 1);
            Ok(Log::at(ours.clone()))
        };

        // A match in another repository's log computes the placement, but
        // records nothing from that log.
        let theirs = entry(now, Purpose::Handoff, None, vec![delivered("a", 1)]);
        write_log(&dir.join("git-theirs.jsonl"), std::slice::from_ref(&theirs));
        assert_eq!(context_in(Some(&dir), now, own, &want), Context::default());
        assert_eq!(called.get(), 1);

        // This repository's own match is recorded.
        let mine = entry(now, Purpose::Execute, Some("r"), vec![delivered("b", 1)]);
        write_log(&ours, std::slice::from_ref(&mine));
        let context = context_in(Some(&dir), now, own, &want);
        assert_eq!(context.records, Some(vec![delivered("b", 1)]));

        // Without a placement nothing is recorded.
        let lost = |_: &Path| -> Result<Log> { Err("no placement".into()) };
        assert_eq!(context_in(Some(&dir), now, lost, &want), Context::default());

        // A log that cannot be read might be this repository's: the
        // placement tells, and only this repository's own log is read.
        fs::remove_file(dir.join("git-theirs.jsonl")).unwrap();
        fs::remove_file(&ours).unwrap();
        fs::create_dir(dir.join("git-unreadable.jsonl")).unwrap();
        called.set(0);
        assert_eq!(context_in(Some(&dir), now, own, &want), Context::default());
        assert_eq!(called.get(), 1);
        fs::create_dir(&ours).unwrap();
        assert_eq!(context_in(Some(&dir), now, own, &want), Context::default());

        // So does a deliveries path that cannot be listed.
        let file = tmp.path().join("file");
        fs::write(&file, "not a directory").unwrap();
        called.set(0);
        assert_eq!(context_in(Some(&file), now, own, &want), Context::default());
        assert_eq!(called.get(), 1);
    }

    #[test]
    fn replayed_contexts_add_up_per_provider() {
        let mut ledger = Deliveries::default();
        ledger.add(None, None);
        assert_eq!(ledger, Deliveries::default());
        let trimmed = Record {
            dropped: 2,
            ..delivered("notes", 1)
        };
        ledger.add(Some(&[delivered("notes", 2), trimmed]), None);
        ledger.add(
            Some(&[
                failed("broken", ErrorKind::Exit),
                failed("broken", ErrorKind::Timeout),
                failed("broken", ErrorKind::Exit),
            ]),
            Some(3),
        );
        // What T4 prints: names in order, error kinds in declaration order.
        assert_eq!(
            json!(ledger),
            json!({"providers": {
                     "broken": {"deliveries": 0, "errors": {"timeout": 1, "exit": 2},
                                "trimmed": 0, "bytes": 0},
                     "notes": {"deliveries": 2, "errors": {}, "trimmed": 1, "bytes": 30}},
                   "unlisted": 0, "omitted": 3})
        );

        // Crafted counts saturate instead of panicking or wrapping.
        let huge = Record {
            bytes: usize::MAX,
            dropped: usize::MAX,
            ..delivered("notes", 1)
        };
        for _ in 0..2 {
            ledger.add(Some(std::slice::from_ref(&huge)), Some(usize::MAX));
        }
        assert_eq!(ledger.omitted, u64::MAX);
        assert_eq!(ledger.providers["notes"].bytes, u64::MAX);
        assert_eq!(ledger.providers["notes"].deliveries, 4);

        // At most 256 names; further names are counted apart, and the names
        // already kept go on counting.
        let mut ledger = Deliveries::default();
        let many: Vec<Record> = (0..300)
            .map(|n| delivered(&format!("p{n:03}"), 1))
            .collect();
        ledger.add(Some(&many), None);
        ledger.add(Some(&many[..1]), None);
        assert_eq!(ledger.providers.len(), PROVIDER_LIMIT);
        assert_eq!(ledger.unlisted, 300 - 256);
        assert_eq!(ledger.providers["p000"].deliveries, 2);
        assert!(!ledger.providers.contains_key("p256"));
    }
}
