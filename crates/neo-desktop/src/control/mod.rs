//! Commands, events, key bindings, rules and hooks: what every Neo app
//! offers so that its settings file, a script or the `neo` command line can
//! drive it. See `docs/design/plugins-and-config.md`, §1 to §4.4.
//!
//! An app names what it can do as [`Commands`], each made into one of its
//! own messages, and says what happens to it as events. A [`Control`] made
//! from them reads the keys, rules and hooks in the settings files
//! ([`shape`]), turns key presses into commands, runs hooks when events
//! happen, and listens on a socket of its own for the `neo` command line
//! ([`ipc`]).
//!
//! ```no_run
//! # use neo_desktop::control::{Commands, Control};
//! #[derive(Clone)]
//! enum Msg { Clear, Insert(String) }
//!
//! fn commands() -> Commands<Msg> {
//!     Commands::new("neo-calculator", "calculator")
//!         .add("clear", "Empties the input.", || Msg::Clear)
//!         .with("insert", "TEXT", "Types TEXT into the input.", |a| Ok(Msg::Insert(a.text(0)?)))
//!         .event("result", "expression, value", "An expression was worked out with Enter.")
//! }
//! let control = Control::new(commands());
//! ```
//!
//! The app then hands its proxy to [`Control::start`] in `App::start`, asks
//! [`Control::on_key`] first in `App::on_key`, calls [`Control::poll`]
//! with its settings poll, and [`Control::emit`] when something happens.

pub mod glob;
pub mod ipc;
pub mod keys;
pub mod schema;
pub mod shape;

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use neo::{KeyEvent, Proxy};
use serde_json::{Map, Value, json};

pub use keys::Chord;
pub use schema::{Effect, Param, Type};
pub use shape::{Binding, Hook, Invocation, Rule, Shape};

use crate::DesktopMsg;

/// What a command is, for `neo list commands`, the Settings panel and Neo
/// Flow's palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandInfo {
    /// Its full name: `code.open`.
    pub name: String,
    /// What it takes, as `neo` shows it: `PATH [LINE]`. Empty for nothing.
    pub args: String,
    pub help: String,
    /// Its arguments with their types, or none for a command whose
    /// arguments are only described for people (an older app's).
    pub params: Option<Vec<Param>>,
    /// What it answers with, for a command made by [`Commands::query`].
    /// Other commands answer once they are handed to the app.
    pub result: Option<Type>,
    /// What running it does; none if the app has not said, which a flow
    /// takes as [`Effect::Outward`].
    pub effect: Option<Effect>,
    /// How long `neo` waits for a query's answer.
    pub timeout: Duration,
}

impl CommandInfo {
    /// Its arguments and result as JSON, for the socket: `params`
    /// (`[{name, type, optional}]`), `schema` (JSON Schema of the arguments
    /// as an object, as MCP gives a tool's input), `result`,
    /// `result_schema` and `effect`.
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "args": self.args,
            "help": self.help,
            "params": self.params.as_ref().map(|ps| ps.iter().map(param_json).collect::<Vec<_>>()),
            "schema": self.params.as_ref().map(|ps| schema::object_schema(ps)),
            "result": self.result.as_ref().map(Type::to_string),
            "result_schema": self.result.as_ref().map(Type::json_schema),
            "effect": self.effect.map(Effect::as_str),
        })
    }
}

/// What an event is and what it carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventInfo {
    /// Its full name: `code.saved`.
    pub name: String,
    /// The fields it carries, by name: `path, language`.
    pub fields: String,
    pub help: String,
    /// The fields with their types; `any` for a field given no type.
    pub params: Vec<Param>,
}

impl EventInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "fields": self.fields,
            "help": self.help,
            "params": self.params.iter().map(param_json).collect::<Vec<_>>(),
            "schema": schema::object_schema(&self.params),
        })
    }
}

type Handler<M> = Arc<dyn Fn(&Args, Reply) -> Result<M, String> + Send + Sync>;

/// How long `neo` waits for a query's answer, unless the command says.
pub const ANSWER_WAIT: Duration = Duration::from_secs(10);

/// Where a query's answer goes: kept in the message the query makes, and
/// given the answer when the app has it. Clones share one answer, and the
/// first given is the one sent. A reply every copy of which is dropped
/// unanswered tells whoever asked that no answer came.
///
/// Two replies are always equal, so that a message holding one compares
/// by what else it holds.
#[derive(Clone, Default)]
pub struct Reply(Option<Arc<Mutex<Option<AnswerSender>>>>, Option<u32>);

type AnswerSender = std::sync::mpsc::Sender<Result<Value, String>>;

impl Reply {
    /// A reply nobody waits for: a query run by a key or a hook.
    pub fn detached() -> Self {
        Self(None, None)
    }

    fn pair(peer: Option<u32>) -> (Self, std::sync::mpsc::Receiver<Result<Value, String>>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (Self(Some(Arc::new(Mutex::new(Some(tx)))), peer), rx)
    }

    /// The process that asked, as the system says (its id), when the query
    /// came over the socket and the system could tell.
    pub fn peer(&self) -> Option<u32> {
        self.1
    }

    /// Whether someone waits for the answer.
    pub fn wanted(&self) -> bool {
        self.0.as_ref().is_some_and(|s| s.lock().is_ok_and(|s| s.is_some()))
    }

    /// Answers with `value`.
    pub fn send(&self, value: impl Into<Value>) {
        self.answer(Ok(value.into()));
    }

    /// Answers that the query could not be done, and why.
    pub fn fail(&self, why: impl Into<String>) {
        self.answer(Err(why.into()));
    }

    fn answer(&self, a: Result<Value, String>) {
        if let Some(slot) = &self.0
            && let Ok(mut slot) = slot.lock()
            && let Some(tx) = slot.take()
        {
            let _ = tx.send(a);
        }
    }
}

impl PartialEq for Reply {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.wanted() { "Reply(waited for)" } else { "Reply" })
    }
}

/// A query's answer to come: what [`Commands::resolve_asking`] gives with
/// the message, for the socket to wait on.
pub struct Answer {
    pub(crate) rx: std::sync::mpsc::Receiver<Result<Value, String>>,
    pub(crate) result: Type,
    pub(crate) timeout: Duration,
    pub(crate) name: String,
}

impl Answer {
    /// Waits for the app's answer, taken as the command's result type.
    pub fn wait(self) -> Result<Value, String> {
        use std::sync::mpsc::RecvTimeoutError;
        match self.rx.recv_timeout(self.timeout) {
            Ok(Ok(v)) => self.result.coerce(&v).map_err(|e| format!("{} answered with something that is not its result: it should be {e}", self.name)),
            Ok(Err(e)) => Err(e),
            Err(RecvTimeoutError::Timeout) => Err(format!("{} did not answer within {} seconds", self.name, self.timeout.as_secs_f32())),
            Err(RecvTimeoutError::Disconnected) => Err(format!("{} was run but gave no answer", self.name)),
        }
    }
}

/// What an app can be asked to do, by name, and what it says happened.
pub struct Commands<M> {
    /// The app's file name, `neo-code`: its settings are
    /// `apps/neo-code.toml`.
    pub app: String,
    /// What its commands and events begin with: `code`.
    pub prefix: String,
    list: Vec<(CommandInfo, Handler<M>)>,
    events: Vec<EventInfo>,
}

impl<M> Commands<M> {
    pub fn new(app: &str, prefix: &str) -> Self {
        Self { app: app.to_owned(), prefix: prefix.to_owned(), list: vec![], events: vec![] }
    }

    fn full(&self, name: &str) -> String {
        format!("{}.{name}", self.prefix)
    }

    /// A command that takes nothing.
    pub fn add(self, name: &str, help: &str, make: impl Fn() -> M + Send + Sync + 'static) -> Self {
        self.with(name, "", help, move |_| Ok(make()))
    }

    /// A command that takes arguments. `args` is their signature,
    /// `path: path, line?: integer` (see [`schema`]): each argument is
    /// checked and taken as its type before `make` reads it. Text with no
    /// `:` in it, `PATH [LINE]`, only says which for people, and `make`
    /// reads them as they come.
    ///
    /// # Panics
    ///
    /// If the signature has a mistake, naming it, so that the app's first
    /// test or start shows it.
    pub fn with(self, name: &str, args: &str, help: &str, make: impl Fn(&Args) -> Result<M, String> + Send + Sync + 'static) -> Self {
        let params = self.signature(name, args);
        self.push(name, args, help, params, None, Arc::new(move |a, _| make(a)))
    }

    /// A command that answers with a value of type `result`
    /// (`path`, `{x: number, y: number}`, `list text`): `make` keeps the
    /// [`Reply`] in its message, and the app answers through it once it has
    /// the value. `neo run` waits [`ANSWER_WAIT`] for the answer, or what
    /// [`Commands::timeout`] says.
    ///
    /// # Panics
    ///
    /// As [`with`](Self::with), for `args` or `result`.
    pub fn query(self, name: &str, args: &str, result: &str, help: &str, make: impl Fn(&Args, Reply) -> Result<M, String> + Send + Sync + 'static) -> Self {
        let params = Some(self.signature(name, args).unwrap_or_else(|| panic!("{}: a query's arguments need types (“path: path”), not “{args}”", self.full(name))));
        let result = schema::parse_type(result).unwrap_or_else(|e| panic!("{}'s result: {e}", self.full(name)));
        self.push(name, args, help, params, Some(result), Arc::new(make))
    }

    fn signature(&self, name: &str, args: &str) -> Option<Vec<Param>> {
        if args.trim().is_empty() {
            return Some(vec![]);
        }
        args.contains(':').then(|| schema::parse_params(args).unwrap_or_else(|e| panic!("{}'s arguments: {e}", self.full(name))))
    }

    fn push(mut self, name: &str, args: &str, help: &str, params: Option<Vec<Param>>, result: Option<Type>, make: Handler<M>) -> Self {
        let usage = params.as_deref().map_or_else(|| args.to_owned(), schema::usage);
        let info = CommandInfo { name: self.full(name), args: usage, help: help.to_owned(), params, result, effect: None, timeout: ANSWER_WAIT };
        self.list.retain(|(i, _)| i.name != info.name);
        self.list.push((info, make));
        self
    }

    fn last(&mut self, what: &str) -> &mut CommandInfo {
        match self.list.last_mut() {
            Some((info, _)) => info,
            None => panic!("{}: {what} says what the command before it does, and there is none", self.prefix),
        }
    }

    /// Says what the command just added does: only looks
    /// ([`Effect::Read`]), changes something here ([`Effect::Change`]), or
    /// reaches others or can't be undone ([`Effect::Outward`]).
    pub fn effect(mut self, effect: Effect) -> Self {
        self.last("effect").effect = Some(effect);
        self
    }

    /// How long `neo` waits for the query just added to answer, for one
    /// that waits on a person, as picking an area of the screen does.
    pub fn timeout(mut self, wait: Duration) -> Self {
        self.last("timeout").timeout = wait;
        self
    }

    /// An event the app emits, with the fields it carries: `path,
    /// language`, or with their types, `path: path, language: text`.
    ///
    /// # Panics
    ///
    /// If a field's type has a mistake, naming it.
    pub fn event(mut self, name: &str, fields: &str, help: &str) -> Self {
        let params = schema::parse_fields(fields).unwrap_or_else(|e| panic!("{}'s fields: {e}", self.full(name)));
        let names = params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
        self.events.push(EventInfo { name: self.full(name), fields: names, help: help.to_owned(), params });
        self
    }

    /// The commands every app has: its settings panel, opened and closed,
    /// and its updates looked for, as the Neo Installer asks of an app it
    /// has just updated so that the app's own Restart button shows at once.
    pub fn desktop(self, wrap: impl Fn(DesktopMsg) -> M + Send + Sync + Clone + 'static) -> Self {
        let close = wrap.clone();
        let check = wrap.clone();
        let restart = wrap.clone();
        self.add("settings", "Opens this app's settings.", move || wrap(DesktopMsg::OpenSettings))
            .effect(Effect::Change)
            .add("settings.close", "Closes this app's settings.", move || close(DesktopMsg::CloseSettings))
            .effect(Effect::Change)
            .add("updates.check", "Looks for an update now, as Check Now in its settings does.", move || check(DesktopMsg::CheckForUpdates))
            .effect(Effect::Read)
            .add("updates.restart", RESTART_HELP, move || restart(DesktopMsg::RestartNow))
            .effect(Effect::Change)
            .event("settings-changed", "", "The keys, rules or hooks in a settings file changed and were read again.")
    }

    /// Only the command NeoToolbox's Restart button runs, for an app that
    /// does not take [`Commands::desktop`]: `make` gives the message that
    /// restarts it, which calls [`crate::update::restart_when_free`].
    pub fn restart(self, make: impl Fn() -> M + Send + Sync + 'static) -> Self {
        self.add("updates.restart", RESTART_HELP, make).effect(Effect::Change)
    }

    pub fn commands(&self) -> impl Iterator<Item = &CommandInfo> {
        self.list.iter().map(|(i, _)| i)
    }

    /// The command with this full name.
    pub fn info(&self, name: &str) -> Option<&CommandInfo> {
        self.commands().find(|i| i.name == name)
    }

    pub fn events(&self) -> &[EventInfo] {
        &self.events
    }

    /// The message a command is, or why it cannot be run. A query's answer
    /// goes nowhere: this is for keys and hooks.
    pub fn resolve(&self, run: &Invocation) -> Result<M, String> {
        self.make(run, Reply::detached())
    }

    /// The message a command is, with its answer to wait for if it is a
    /// query, or why it cannot be run.
    pub fn resolve_asking(&self, run: &Invocation) -> Result<(M, Option<Answer>), String> {
        self.resolve_asking_from(run, None)
    }

    /// The same, for a query from the process `peer`, which its reply
    /// carries.
    pub fn resolve_asking_from(&self, run: &Invocation, peer: Option<u32>) -> Result<(M, Option<Answer>), String> {
        let wants = self.info(&run.name).and_then(|i| Some((i.result.clone()?, i.timeout)));
        match wants {
            Some((result, timeout)) => {
                let (reply, rx) = Reply::pair(peer);
                let m = self.make(run, reply)?;
                Ok((m, Some(Answer { rx, result, timeout, name: run.name.clone() })))
            }
            None => self.make(run, Reply::detached()).map(|m| (m, None)),
        }
    }

    /// Named arguments, `{"path": "a.rs", "line": 3}`, in the order the
    /// command takes them, for a typed command.
    pub fn positional(&self, name: &str, named: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let info = self.info(name).ok_or_else(|| self.unknown(name))?;
        let Some(params) = &info.params else { return Err(format!("{name} does not say the names of its arguments, so give them in order")) };
        if let Some(extra) = named.keys().find(|k| !params.iter().any(|p| &p.name == *k)) {
            let names = params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>();
            return Err(if names.is_empty() { format!("{name} takes no arguments, and was given “{extra}”") } else { format!("{name} has no argument “{extra}”; it takes {}", names.join(", ")) });
        }
        let mut out: Vec<Value> = params.iter().map(|p| named.get(&p.name).cloned().unwrap_or(Value::Null)).collect();
        while out.last().is_some_and(Value::is_null) {
            out.pop();
        }
        Ok(out)
    }

    fn unknown(&self, name: &str) -> String {
        match name.split_once('.') {
            Some((app, _)) if app != self.prefix => format!("{name} is another app's command; this is {}", self.prefix),
            _ => format!("{} has no command {name}; `neo list commands {}` shows what it has", self.prefix, self.prefix),
        }
    }

    fn make(&self, run: &Invocation, reply: Reply) -> Result<M, String> {
        if let Some(script) = run.name.strip_prefix("script:") {
            return Err(format!("“script:{script}” is a script, and Neo can't run scripts yet: they are to be written in Idyll, which can't be hosted by an app so far"));
        }
        let Some((info, make)) = self.list.iter().find(|(i, _)| i.name == run.name) else { return Err(self.unknown(&run.name)) };
        match &info.params {
            Some(params) => {
                let values = check(info, params, &run.args)?;
                make(&Args { name: &info.name, usage: &info.args, values: &values }, reply)
            }
            None => make(&Args { name: &info.name, usage: &info.args, values: &run.args }, reply),
        }
    }
}

/// A typed command's arguments, each taken as its type, or why one is not.
fn check(info: &CommandInfo, params: &[Param], args: &[Value]) -> Result<Vec<Value>, String> {
    let usage = if info.args.is_empty() { info.name.clone() } else { format!("{} {}", info.name, info.args) };
    if args.len() > params.len() {
        return Err(match params.len() {
            0 => format!("{} takes no arguments, and was given {}", info.name, args.len()),
            n => format!("{} takes at most {n} argument{}, and was given {} ({usage})", info.name, if n == 1 { "" } else { "s" }, args.len()),
        });
    }
    let mut out = Vec::with_capacity(params.len());
    for (i, p) in params.iter().enumerate() {
        match args.get(i).filter(|v| !v.is_null()) {
            Some(v) => out.push(p.ty.coerce(v).map_err(|e| format!("{}'s argument {} ({}) should be {e} ({usage})", info.name, i + 1, p.name))?),
            None if p.optional => out.push(Value::Null),
            None => return Err(format!("{} needs {} as its argument {} ({}) ({usage})", info.name, p.ty.describe(), i + 1, p.name)),
        }
    }
    while out.last().is_some_and(Value::is_null) {
        out.pop();
    }
    Ok(out)
}

/// A command's arguments, read with what went wrong said for people.
pub struct Args<'a> {
    name: &'a str,
    usage: &'a str,
    values: &'a [Value],
}

impl Args<'_> {
    fn missing(&self, i: usize, what: &str) -> String {
        let usage = if self.usage.is_empty() { String::new() } else { format!(" ({} {})", self.name, self.usage) };
        format!("{} needs {what} as its argument {}{usage}", self.name, i + 1)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&Value> {
        self.values.get(i)
    }

    /// Text; a number or a yes or no is taken as its text.
    pub fn text(&self, i: usize) -> Result<String, String> {
        match self.values.get(i) {
            Some(Value::String(s)) => Ok(s.clone()),
            Some(v @ (Value::Number(_) | Value::Bool(_))) => Ok(v.to_string()),
            _ => Err(self.missing(i, "text")),
        }
    }

    /// A number; text that is one is taken as it.
    pub fn number(&self, i: usize) -> Result<f64, String> {
        match self.values.get(i) {
            Some(Value::Number(n)) => n.as_f64().ok_or_else(|| self.missing(i, "a number")),
            Some(Value::String(s)) => s.trim().parse().map_err(|_| self.missing(i, "a number")),
            _ => Err(self.missing(i, "a number")),
        }
    }

    /// Yes or no: `true`, `on`, `yes` and `1` are yes.
    pub fn flag(&self, i: usize) -> Result<bool, String> {
        match self.values.get(i) {
            Some(Value::Bool(b)) => Ok(*b),
            Some(Value::String(s)) => match s.to_ascii_lowercase().as_str() {
                "true" | "on" | "yes" | "1" => Ok(true),
                "false" | "off" | "no" | "0" => Ok(false),
                _ => Err(self.missing(i, "true or false")),
            },
            Some(Value::Number(n)) => Ok(n.as_f64() != Some(0.0)),
            _ => Err(self.missing(i, "true or false")),
        }
    }

    /// A path, with a leading `~` made the home folder.
    pub fn path(&self, i: usize) -> Result<PathBuf, String> {
        let t = self.text(i).map_err(|_| self.missing(i, "a path"))?;
        Ok(match t.strip_prefix("~/") {
            Some(rest) => std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map_or_else(|| PathBuf::from(&t), |h| PathBuf::from(h).join(rest)),
            None => PathBuf::from(t),
        })
    }

    /// The argument at `i` if there is one.
    pub fn optional<T>(&self, i: usize, read: impl Fn(&Self, usize) -> Result<T, String>) -> Result<Option<T>, String> {
        if self.values.get(i).is_none_or(Value::is_null) { Ok(None) } else { read(self, i).map(Some) }
    }
}

/// Someone watching events: `neo watch`.
pub(crate) struct Watcher {
    /// Events whose names end with one of these, or every event.
    pub wants: Vec<String>,
    pub send: std::sync::mpsc::Sender<String>,
}

impl Watcher {
    fn wants(&self, name: &str) -> bool {
        self.wants.is_empty() || self.wants.iter().any(|w| name == w || name.ends_with(&format!(".{w}")))
    }
}

/// What the socket's listener shares with the app.
pub(crate) struct Shared<M> {
    pub commands: Arc<Commands<M>>,
    pub shape: Mutex<Shape>,
    pub watchers: Mutex<Vec<Watcher>>,
    /// Hands a message to the app, from any thread: its proxy.
    pub send: Sender<M>,
}

/// How a message reaches the app from another thread.
pub type Sender<M> = Arc<dyn Fn(M) -> bool + Send + Sync>;

/// How long a key sequence waits for its next key.
const SEQUENCE_WAIT: Duration = Duration::from_millis(1500);

/// An app's commands, with its keys, rules and hooks from the settings
/// files, and its socket for the `neo` command line.
pub struct Control<M> {
    commands: Arc<Commands<M>>,
    shape: Shape,
    stamps: Vec<Option<SystemTime>>,
    shared: Option<Arc<Shared<M>>>,
    /// The keys of a sequence pressed so far, and when the last was.
    pending: RefCell<(Vec<KeyEvent>, Instant)>,
    /// Why the last command from a key or a hook could not run.
    failed: RefCell<Option<String>>,
}

impl<M: Clone + Send + 'static> Control<M> {
    /// Reads the app's keys, rules and hooks from the settings folder.
    pub fn new(commands: Commands<M>) -> Self {
        let shape = Shape::load(&commands.app);
        Self::with_shape(commands, shape)
    }

    /// As [`new`](Self::new), with settings read already, for tests.
    pub fn with_shape(commands: Commands<M>, shape: Shape) -> Self {
        let stamps = shape.files.iter().map(|f| crate::config::modified(f)).collect();
        Self { commands: Arc::new(commands), shape, stamps, shared: None, pending: RefCell::new((vec![], Instant::now())), failed: RefCell::new(None) }
    }

    pub fn commands(&self) -> &Commands<M> {
        &self.commands
    }

    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// Mistakes in the keys, rules and hooks of the files, each naming its
    /// file, for the app to show as it shows other settings mistakes.
    pub fn problems(&self) -> &[String] {
        &self.shape.problems
    }

    /// Hands every event the app says happened to `send`, as `neo watch`
    /// is given them: one JSON object a line. Once started.
    pub fn watch(&self, send: std::sync::mpsc::Sender<String>) {
        if let Some(shared) = &self.shared
            && let Ok(mut watchers) = shared.watchers.lock()
        {
            watchers.push(Watcher { wants: vec![], send });
        }
    }

    /// Why the last command a key or a hook ran could not be, once.
    pub fn take_failure(&self) -> Option<String> {
        self.failed.borrow_mut().take()
    }

    /// Starts listening for the `neo` command line, and keeps the proxy
    /// to run hooks with. Call from `App::start`. Another copy of the app
    /// already listening keeps the socket, and this one goes without, unless
    /// that copy ends within 20 seconds.
    pub fn start(&mut self, proxy: Proxy<M>) {
        self.start_with(Arc::new(move |m| proxy.send(m)), true);
    }

    /// As [`start`](Self::start), handing messages to `send`, and listening
    /// on the socket only if `listen`.
    pub fn start_with(&mut self, send: Sender<M>, listen: bool) {
        let shared = Arc::new(Shared { commands: self.commands.clone(), shape: Mutex::new(self.shape.clone()), watchers: Mutex::new(vec![]), send });
        if listen && let Err(e) = ipc::serve(shared.clone()) {
            eprintln!("{}: not listening for `neo`: {e}", self.commands.prefix);
            // The copy that has it may be ending, as the old one does just
            // after a restart on Windows: listen once it has gone.
            let (shared, prefix) = (shared.clone(), self.commands.prefix.clone());
            let _ = std::thread::Builder::new().name(format!("neo-{prefix}-listen-later")).spawn(move || {
                for _ in 0..80 {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    if ipc::serve(shared.clone()).is_ok() {
                        eprintln!("{prefix}: listening for `neo` now");
                        return;
                    }
                }
            });
        }
        self.shared = Some(shared);
    }

    /// The message a command is, or why it cannot be.
    pub fn resolve(&self, run: &Invocation) -> Result<M, String> {
        self.commands.resolve(run)
    }

    /// The command a key press runs, for `App::on_key`, before the app's own
    /// keys so that the user's win. `mode` is the app's mode, for an app
    /// that has them (`normal`), so that `[keys.normal]` counts.
    ///
    /// A press that begins a sequence (`space` of `space f`) is left to the
    /// app, since it is not a command yet.
    pub fn on_key(&self, k: &KeyEvent, mode: Option<&str>) -> Option<M> {
        if !k.pressed || self.shape.bindings.is_empty() {
            return None;
        }
        let in_mode = |b: &&Binding| b.mode.is_none() || b.mode.as_deref() == mode;
        let matches = |seq: &[KeyEvent], b: &Binding, whole: bool| (if whole { b.keys.len() == seq.len() } else { b.keys.len() > seq.len() }) && b.keys.iter().zip(seq).all(|(c, k)| c.is(k));
        let mut pending = self.pending.borrow_mut();
        let mut seq = if pending.1.elapsed() < SEQUENCE_WAIT { std::mem::take(&mut pending.0) } else { vec![] };
        seq.push(k.clone());
        loop {
            // The latest binding of the keys wins, a mode's over the app's.
            let found = self.shape.bindings.iter().filter(in_mode).filter(|b| matches(&seq, b, true)).max_by_key(|b| b.mode.is_some());
            if let Some(b) = found {
                *pending = (vec![], Instant::now());
                return match self.commands.resolve(&b.run) {
                    Ok(m) => Some(m),
                    Err(e) => {
                        *self.failed.borrow_mut() = Some(format!("{}: {e}", b.written));
                        None
                    }
                };
            }
            if self.shape.bindings.iter().filter(in_mode).any(|b| matches(&seq, b, false)) {
                *pending = (seq, Instant::now());
                return None;
            }
            // Not a sequence after all: this key on its own, if it was not.
            if seq.len() == 1 {
                *pending = (vec![], Instant::now());
                return None;
            }
            seq = vec![k.clone()];
        }
    }

    /// Tells whoever is watching that something happened, and runs the
    /// hooks waiting for it. `name` is the event's short name, `saved`;
    /// `fields` an object of what happened.
    pub fn emit(&self, name: &str, fields: Value) {
        let full = format!("{}.{name}", self.commands.prefix);
        let fields = match fields {
            Value::Object(m) => m,
            Value::Null => Map::new(),
            other => Map::from_iter([("value".to_owned(), other)]),
        };
        let Some(shared) = &self.shared else { return };
        let line = json!({ "event": full, "fields": fields }).to_string();
        if let Ok(mut watchers) = shared.watchers.lock() {
            watchers.retain(|w| !w.wants(&full) || w.send.send(line.clone()).is_ok());
        }
        for run in self.shape.hooks_for(&full, &fields) {
            match self.commands.resolve(run) {
                // Through the proxy, so that it is handled after what is
                // being handled now, as its own message.
                Ok(m) => {
                    (shared.send)(m);
                }
                Err(e) => *self.failed.borrow_mut() = Some(format!("A hook on {full}: {e}")),
            }
        }
    }

    /// A setting as it stands, by dotted name, after `[when.*]` blocks and
    /// the rules that hold of what is `known` (the open file, the project).
    pub fn setting(&self, name: &str, known: &Value) -> Option<Value> {
        let empty = Map::new();
        self.shape.setting(name, known.as_object().unwrap_or(&empty))
    }

    /// Reads the files again if any has changed. Call with the app's poll
    /// of its settings. Returns true if they had.
    pub fn poll(&mut self) -> bool {
        // Files not there are watched too, so that one appearing counts.
        let stamps: Vec<_> = self.shape.files.iter().map(|f| crate::config::modified(f)).collect();
        if stamps == self.stamps {
            return false;
        }
        let now = Shape::load(&self.commands.app);
        self.stamps = now.files.iter().map(|f| crate::config::modified(f)).collect();
        let changed = now != self.shape;
        self.shape = now;
        if let Some(shared) = &self.shared
            && let Ok(mut s) = shared.shape.lock()
        {
            *s = self.shape.clone();
        }
        if changed {
            self.emit("settings-changed", json!({}));
        }
        changed
    }
}

/// What NeoToolbox's Restart button does to a running app.
const RESTART_HELP: &str = "Starts the app again on the version installed: at once, or once nothing would be lost, such as a recording or changes not saved.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::keys::press;
    use neo::{Key, Modifiers};

    #[derive(Clone, Debug, PartialEq)]
    enum Msg {
        Save,
        Open(PathBuf, Option<f64>),
        Picker,
        Desktop(DesktopMsg),
    }

    fn commands() -> Commands<Msg> {
        Commands::new("neo-test", "test")
            .add("save", "Saves.", || Msg::Save)
            .with("open", "PATH [LINE]", "Opens PATH.", |a| Ok(Msg::Open(a.path(0)?, a.optional(1, Args::number)?)))
            .add("picker", "Picks a file.", || Msg::Picker)
            .event("saved", "path", "A file was saved.")
            .desktop(Msg::Desktop)
    }

    fn shape(toml: &str) -> Shape {
        let d = std::env::temp_dir().join(format!("neo-control-{}-{}", std::process::id(), toml.len()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("t.toml"), toml).unwrap();
        let s = Shape::read(&[d.join("t.toml")], &shape::Machine { os: "linux".into(), host: "h".into() });
        std::fs::remove_dir_all(d).unwrap();
        s
    }

    const CTRL: Modifiers = Modifiers { ctrl: true, shift: false, alt: false, logo: false };
    const NONE: Modifiers = Modifiers { ctrl: false, shift: false, alt: false, logo: false };

    #[test]
    fn commands_are_made_into_messages_with_their_arguments() {
        let c = commands();
        assert_eq!(c.resolve(&Invocation::new("test.save")), Ok(Msg::Save));
        assert_eq!(c.resolve(&Invocation { name: "test.open".into(), args: vec![json!("a.rs"), json!(12)] }), Ok(Msg::Open("a.rs".into(), Some(12.0))));
        assert_eq!(c.resolve(&Invocation { name: "test.open".into(), args: vec![json!("a.rs"), json!("7")] }), Ok(Msg::Open("a.rs".into(), Some(7.0))));
        assert_eq!(c.resolve(&Invocation::new("test.open")), Err("test.open needs a path as its argument 1 (test.open PATH [LINE])".into()));
        assert_eq!(c.resolve(&Invocation::new("test.settings")), Ok(Msg::Desktop(DesktopMsg::OpenSettings)));
        assert!(c.resolve(&Invocation::new("test.nothing")).unwrap_err().contains("has no command test.nothing"));
        assert!(c.resolve(&Invocation::new("code.save")).unwrap_err().contains("another app's command"));
        assert!(c.resolve(&Invocation::new("script:runTests")).unwrap_err().contains("can't run scripts yet"));
        assert_eq!(c.commands().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["test.save", "test.open", "test.picker", "test.settings", "test.settings.close", "test.updates.check", "test.updates.restart"]);
        assert_eq!(c.events().iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["test.saved", "test.settings-changed"]);
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Typed {
        Go(PathBuf, Option<i64>),
        Scheme(String),
        Size(Reply),
    }

    fn typed() -> Commands<Typed> {
        Commands::new("neo-test", "test")
            .with("go", "path: path, line?: integer", "Goes to PATH.", |a| Ok(Typed::Go(a.path(0)?, a.optional(1, Args::number)?.map(|n| n as i64))))
            .effect(Effect::Change)
            .with("scheme", "scheme: auto|light|dark", "Sets the scheme.", |a| Ok(Typed::Scheme(a.text(0)?)))
            .query("size", "", "{width: integer, height: integer}", "The window's size.", |_, reply| Ok(Typed::Size(reply)))
            .effect(Effect::Read)
            .event("went", "path: path, line: integer, how", "Went somewhere.")
    }

    #[test]
    fn typed_commands_check_their_arguments() {
        let c = typed();
        let go = |args: Vec<Value>| c.resolve(&Invocation { name: "test.go".into(), args });
        assert_eq!(go(vec![json!("a.rs"), json!("12")]), Ok(Typed::Go("a.rs".into(), Some(12))));
        assert_eq!(go(vec![json!("a.rs")]), Ok(Typed::Go("a.rs".into(), None)));
        assert_eq!(go(vec![json!("a.rs"), Value::Null]), Ok(Typed::Go("a.rs".into(), None)));
        assert_eq!(go(vec![]), Err("test.go needs a path as its argument 1 (path) (test.go PATH [LINE])".into()));
        assert_eq!(go(vec![json!("a.rs"), json!("twelve")]), Err("test.go's argument 2 (line) should be a whole number, not “twelve” (test.go PATH [LINE])".into()));
        assert_eq!(go(vec![json!("a"), json!(1), json!(2)]), Err("test.go takes at most 2 arguments, and was given 3 (test.go PATH [LINE])".into()));
        assert_eq!(c.resolve(&Invocation { name: "test.scheme".into(), args: vec![json!("Dark")] }), Ok(Typed::Scheme("dark".into())));
        assert_eq!(c.resolve(&Invocation { name: "test.scheme".into(), args: vec![json!("dim")] }), Err("test.scheme's argument 1 (scheme) should be one of auto, light or dark, not “dim” (test.scheme auto|light|dark)".into()));
        assert_eq!(c.resolve(&Invocation { name: "test.size".into(), args: vec![json!(1)] }), Err("test.size takes no arguments, and was given 1".into()));
        let info = c.info("test.go").unwrap();
        assert_eq!((info.args.as_str(), info.effect, info.result.clone()), ("PATH [LINE]", Some(Effect::Change), None));
        assert_eq!(c.info("test.scheme").unwrap().effect, None, "not said");
        assert_eq!(c.info("test.size").unwrap().result.as_ref().map(Type::to_string), Some("{width: integer, height: integer}".into()));
        assert_eq!(c.info("test.go").unwrap().to_json()["schema"]["required"], json!(["path"]));
        assert_eq!(c.events()[0].fields, "path, line, how");
        assert_eq!(c.events()[0].params[2].ty, Type::Any);
    }

    #[test]
    fn named_arguments_are_put_in_order() {
        let c = typed();
        let named = |v: Value| c.positional("test.go", v.as_object().unwrap());
        assert_eq!(named(json!({ "line": 3, "path": "a.rs" })), Ok(vec![json!("a.rs"), json!(3)]));
        assert_eq!(named(json!({ "path": "a.rs" })), Ok(vec![json!("a.rs")]));
        assert_eq!(named(json!({ "file": "a.rs" })), Err("test.go has no argument “file”; it takes path, line".into()));
        assert!(commands().positional("test.open", &Map::new()).unwrap_err().contains("give them in order"));
    }

    #[test]
    fn a_query_answers_through_its_reply() {
        let c = typed();
        let (m, answer) = c.resolve_asking(&Invocation::new("test.size")).unwrap();
        let Typed::Size(reply) = m.clone() else { panic!("{m:?}") };
        assert!(reply.wanted());
        reply.send(json!({ "width": 800, "height": 600.0 }));
        reply.send(json!({ "width": 1 }));
        assert_eq!(answer.unwrap().wait(), Ok(json!({ "width": 800, "height": 600 })), "the first answer, as the result type");

        let (m, answer) = c.resolve_asking(&Invocation::new("test.size")).unwrap();
        drop(m);
        assert_eq!(answer.unwrap().wait(), Err("test.size was run but gave no answer".into()));

        let (m, answer) = c.resolve_asking(&Invocation::new("test.size")).unwrap();
        let Typed::Size(reply) = m else { unreachable!() };
        reply.send(json!("big"));
        assert!(answer.unwrap().wait().unwrap_err().contains("not its result"));

        let c = typed().timeout(Duration::from_millis(30));
        let (_m, answer) = c.resolve_asking(&Invocation::new("test.size")).unwrap();
        assert_eq!(answer.unwrap().wait(), Err("test.size did not answer within 0.03 seconds".into()));

        let (m, answer) = c.resolve_asking(&Invocation { name: "test.scheme".into(), args: vec![json!("dark")] }).unwrap();
        assert_eq!((m, answer.is_none()), (Typed::Scheme("dark".into()), true), "not a query: answered on being handed over");
        assert!(!matches!(c.resolve(&Invocation::new("test.size")), Ok(Typed::Size(r)) if r.wanted()), "a key's query is waited for by nobody");
    }

    #[test]
    fn the_desktop_commands_say_what_they_do() {
        let c = commands();
        let effect = |n: &str| c.info(n).and_then(|i| i.effect);
        assert_eq!(effect("test.settings"), Some(Effect::Change));
        assert_eq!(effect("test.updates.check"), Some(Effect::Read));
        assert_eq!(effect("test.updates.restart"), Some(Effect::Change));
        assert_eq!(c.info("test.save").unwrap().params, Some(vec![]), "a command that takes nothing is typed");
        assert_eq!(c.info("test.open").unwrap().params, None, "described for people only");
        assert_eq!(c.resolve(&Invocation { name: "test.save".into(), args: vec![json!(1)] }), Err("test.save takes no arguments, and was given 1".into()));
    }

    #[test]
    #[should_panic(expected = "test.go's arguments: in “path: paht”: “paht” is not a type")]
    fn a_mistake_in_a_signature_is_found_at_once() {
        let _ = Commands::new("neo-test", "test").with("go", "path: paht", "", |_| Ok(()));
    }

    #[test]
    fn an_app_without_the_desktop_commands_can_still_be_restarted() {
        let c = Commands::new("neo-test", "test").restart(|| Msg::Save);
        assert_eq!(c.commands().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["test.updates.restart"]);
        assert_eq!(c.resolve(&Invocation::new("test.updates.restart")), Ok(Msg::Save));
    }

    #[test]
    fn keys_run_commands_and_a_sequence_waits_for_its_end() {
        let c = Control::with_shape(commands(), shape("[keys]\n\"ctrl+s\" = \"test.save\"\n\"ctrl+o\" = [\"test.open\", \"~/x.rs\", 3]\n\"ctrl+b\" = \"test.broken\"\n[keys.normal]\n\"space f\" = \"test.picker\"\n"));
        assert_eq!(c.on_key(&press(Key::Character("s".into()), CTRL, None), None), Some(Msg::Save));
        assert!(matches!(c.on_key(&press(Key::Character("o".into()), CTRL, None), None), Some(Msg::Open(_, Some(3.0)))));
        assert_eq!(c.on_key(&press(Key::Character("s".into()), NONE, None), None), None);
        // The mode's keys only in that mode.
        assert_eq!(c.on_key(&press(Key::Space, NONE, Some(" ")), None), None);
        assert_eq!(c.on_key(&press(Key::Character("f".into()), NONE, Some("f")), None), None);
        assert_eq!(c.on_key(&press(Key::Space, NONE, Some(" ")), Some("normal")), None, "the first key of a sequence");
        assert_eq!(c.on_key(&press(Key::Character("f".into()), NONE, Some("f")), Some("normal")), Some(Msg::Picker));
        // A sequence broken off: the key on its own counts.
        assert_eq!(c.on_key(&press(Key::Space, NONE, Some(" ")), Some("normal")), None);
        assert_eq!(c.on_key(&press(Key::Character("s".into()), CTRL, None), Some("normal")), Some(Msg::Save));
        // A key bound to a command there is none of: nothing, and why.
        assert_eq!(c.on_key(&press(Key::Character("b".into()), CTRL, None), None), None);
        assert!(c.take_failure().unwrap().contains("has no command test.broken"));
        assert_eq!(c.take_failure(), None);
    }

    #[test]
    fn hooks_and_watchers_hear_of_events() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (to_app, messages) = std::sync::mpsc::channel();
        let to_app = Mutex::new(to_app);
        let mut c = Control::with_shape(commands(), shape("[[hook]]\non = \"test.saved\"\nwhen = { path = \"*.rs\" }\nrun = \"test.picker\"\n"));
        c.start_with(Arc::new(move |m| to_app.lock().unwrap().send(m).is_ok()), false);
        c.shared.as_ref().unwrap().watchers.lock().unwrap().push(Watcher { wants: vec!["saved".into()], send: tx });
        c.emit("saved", json!({ "path": "/p/lib.rs" }));
        c.emit("saved", json!({ "path": "/p/README.md" }));
        c.emit("opened", json!({ "path": "/p/lib.rs" }));
        let seen: Vec<String> = rx.try_iter().collect();
        assert_eq!(seen, [r#"{"event":"test.saved","fields":{"path":"/p/lib.rs"}}"#, r#"{"event":"test.saved","fields":{"path":"/p/README.md"}}"#]);
        assert_eq!(messages.try_iter().collect::<Vec<_>>(), [Msg::Picker], "the hook ran for the Rust file only");
    }
}

/// A parameter as `list commands` gives it; `target: false` only for one
/// marked `~`, so that older readers see what they always did.
fn param_json(p: &schema::Param) -> Value {
    let mut v = json!({ "name": p.name, "type": p.ty.to_string(), "optional": p.optional });
    if !p.target {
        v["target"] = json!(false);
    }
    v
}
