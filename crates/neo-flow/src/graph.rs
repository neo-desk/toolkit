//! A flow's template: its nodes and wires as written in a `.flow.toml`
//! file, read and checked.
//!
//! ```toml
//! name = "Note my laps"
//! version = 1
//!
//! [params]
//! file = { type = "path", default = "~/laps.txt" }
//!
//! [[node]]
//! id = "lap"
//! kind = "event"
//! event = "stopwatch.lap"
//!
//! [[node]]
//! id = "write"
//! kind = "program"
//! argv = ["sh", "-c", "echo \"$FLOW_SECONDS\" >> \"$FLOW_FILE\""]
//! env = { FILE = "$file" }
//!
//! [[wire]]
//! from = "lap.seconds"
//! to = "write.seconds"
//! ```
//!
//! A wire joins an output port to input ports: `node.port`. Event ports
//! carry things that happen; behavior ports a value at every moment. An
//! event can go only into an event port, and a behavior into a behavior
//! port: `hold` makes an event a behavior, and `snapshot` reads a behavior
//! when an event happens.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use neo_desktop::control::schema::{self, Effect, Param, Type};
use serde_json::{Map, Value, json};

/// Whether a port carries occurrences or a value over time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Event,
    Behavior,
    /// Not a value: a whole node, put into another's slot (a command into
    /// an agent's tools, a memory into its memory). A slot input takes
    /// many wires.
    Slot,
}

impl Flow {
    fn word(self) -> &'static str {
        match self {
            Flow::Event => "an event",
            Flow::Behavior => "a behavior",
            Flow::Slot => "a slot",
        }
    }

    /// As the palette writes it: `event`, `behavior`, `slot`.
    pub fn name(self) -> &'static str {
        match self {
            Flow::Event => "event",
            Flow::Behavior => "behavior",
            Flow::Slot => "slot",
        }
    }
}

/// A node's input or output.
#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    pub name: String,
    pub flow: Flow,
    pub ty: Type,
}

fn port(name: &str, flow: Flow, ty: Type) -> Port {
    Port { name: name.to_owned(), flow, ty }
}

/// What kind of box a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// An app's event, as a source: `event = "recorder.screenshot-saved"`.
    Event,
    /// An app's command, run when its inputs have come.
    Command,
    /// An app's setting, as a behavior: `app = "code"`, `setting = "editor.tabSize"`.
    Setting,
    /// A program: `argv`, `cwd`, `env`, `timeout`, `output`.
    Program,
    /// A tick every `every` seconds, or each day `at = "HH:MM"`.
    Timer,
    /// Started by `neo flow run`, with what it was given.
    Manual,
    Map,
    Filter,
    Merge,
    Fold,
    Hold,
    Snapshot,
    Gate,
    Delay,
    Debounce,
    /// A model in a loop, reaching only the nodes wired into its tools.
    Agent,
    /// Asks a person, and goes on down the branch of their answer.
    Approval,
    /// Named blocks of text an agent can read and change, kept by the runtime.
    Memory,
}

const KINDS: [(&str, Kind); 19] = [
    ("event", Kind::Event),
    ("command", Kind::Command),
    ("setting", Kind::Setting),
    ("program", Kind::Program),
    ("timer", Kind::Timer),
    ("every", Kind::Timer),
    ("manual", Kind::Manual),
    ("map", Kind::Map),
    ("filter", Kind::Filter),
    ("merge", Kind::Merge),
    ("fold", Kind::Fold),
    ("hold", Kind::Hold),
    ("snapshot", Kind::Snapshot),
    ("gate", Kind::Gate),
    ("delay", Kind::Delay),
    ("debounce", Kind::Debounce),
    ("agent", Kind::Agent),
    ("approval", Kind::Approval),
    ("memory", Kind::Memory),
];

/// The answers an approval gives when its template names none.
pub const DEFAULT_ANSWERS: [&str; 2] = ["allow", "deny"];

/// An approval's answers: `answers` as written, else allow and deny.
pub fn answers(node: &Node) -> Vec<String> {
    match node.settings.get("answers").and_then(Value::as_array) {
        Some(a) if !a.is_empty() => a.iter().filter_map(|w| w.as_str().map(str::to_owned)).collect(),
        _ => DEFAULT_ANSWERS.map(str::to_owned).to_vec(),
    }
}

/// The answers of an Approval node that are a person's yes: its `yes`
/// list, or `allow` if that is one of its answers. Only these outputs
/// carry a yes on to an outward command; never `timeout` or `answer`.
pub fn yes_answers(node: &Node) -> Vec<String> {
    let answers = answers(node);
    let named: Vec<String> = node.settings.get("yes").and_then(Value::as_array).map(|a| a.iter().filter_map(|w| w.as_str().map(str::to_owned)).collect()).unwrap_or_else(|| vec!["allow".into()]);
    named.into_iter().filter(|w| answers.contains(w) && !matches!(w.as_str(), "timeout" | "answer")).collect()
}

/// The backends an agent can use.
pub const BACKENDS: [&str; 2] = ["claude-code", "anthropic"];

impl Kind {
    pub fn word(self) -> &'static str {
        KINDS.iter().find(|(_, k)| *k == self).map_or("?", |(w, _)| w)
    }

    /// Whether it does something outside the flow, and so runs as a
    /// logged task that is never repeated once done.
    pub fn effectful(self) -> bool {
        matches!(self, Kind::Command | Kind::Program | Kind::Agent | Kind::Approval)
    }

    /// Whether it can be put into an agent's tools.
    pub fn tool(self) -> bool {
        matches!(self, Kind::Command | Kind::Program)
    }

    /// Whether a run can start at it.
    pub fn source(self) -> bool {
        matches!(self, Kind::Event | Kind::Timer | Kind::Manual)
    }
}

/// What an effectful node does with a new firing while it is busy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Concurrency {
    /// Waits its turn (the default).
    Queue,
    /// Is dropped.
    Drop,
    /// Stops the one running and runs instead (FRP's switch).
    Latest,
    /// Runs beside up to this many.
    Parallel(usize),
}

/// What a task left half done by a runtime that stopped does when the run
/// resumes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnRestart {
    Retry,
    Fail,
}

/// A node as written.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub kind: Kind,
    /// Everything else in its table, as JSON, parameters put in.
    pub settings: Map<String, Value>,
    pub concurrency: Concurrency,
    pub on_restart: OnRestart,
}

impl Node {
    pub fn text(&self, key: &str) -> Option<&str> {
        self.settings.get(key).and_then(Value::as_str)
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.settings.get(key).and_then(Value::as_f64)
    }

    /// `timeout`, `seconds`, `every`: seconds as a duration.
    pub fn seconds(&self, key: &str) -> Option<Duration> {
        self.number(key).filter(|s| s.is_finite() && *s >= 0.0).map(Duration::from_secs_f64)
    }
}

/// `node.port`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PortRef {
    pub node: String,
    pub port: String,
}

impl std::fmt::Display for PortRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.node, self.port)
    }
}

impl PortRef {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.split_once('.') {
            Some((node, port)) if !node.is_empty() && !port.is_empty() => Ok(Self { node: node.to_owned(), port: port.to_owned() }),
            _ => Err(format!("“{s}” should name a node's port, as node.port")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Wire {
    pub from: PortRef,
    pub to: Vec<PortRef>,
}

/// A template's parameter: a hole filled when it is enabled.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamDecl {
    pub name: String,
    pub ty: Type,
    pub default: Option<Value>,
    pub help: String,
}

/// How long things may take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// A run is stopped once it has gone on this long.
    pub run: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { run: Duration::from_secs(600) }
    }
}

/// A template, read and checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Template {
    /// What people call it: `Name my screenshots`.
    pub title: String,
    pub version: i64,
    pub params: Vec<ParamDecl>,
    /// What it says it needs, as written; granted in phase 3.
    pub needs: Value,
    pub nodes: Vec<Node>,
    pub wires: Vec<Wire>,
    pub limits: Limits,
    /// What may be a mistake but runs: a reader agent with tools that
    /// act, an outward command that will ask each time.
    pub warnings: Vec<Warning>,
}

/// Something in a template worth a second look, on a wire or a node.
#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    pub from: Option<PortRef>,
    pub to: Option<PortRef>,
    pub node: Option<String>,
    pub text: String,
}

impl Warning {
    pub fn to_json(&self) -> Value {
        json!({ "from": self.from.as_ref().map(ToString::to_string), "to": self.to.as_ref().map(ToString::to_string), "node": self.node, "text": self.text })
    }
}

/// What a node does when it runs: a command's declared effect (outward if
/// it declares none); a program's `effect` as its template says, else
/// outward if an agent can use it as a tool (what it is given is then the
/// model's to choose), else change; none for the rest.
pub fn effect_of(node: &Node, catalog: &dyn Catalog) -> Option<Effect> {
    match node.kind {
        Kind::Command => Some(node.text("command").and_then(|c| catalog.command(c)).and_then(|s| s.effect).unwrap_or(Effect::Outward)),
        Kind::Program => Some(node.text("effect").and_then(Effect::parse).unwrap_or(if node.settings.get(TOOL_WIRED) == Some(&Value::Bool(true)) { Effect::Outward } else { Effect::Change })),
        _ => None,
    }
}

/// Set by [`read`] on a program wired into an agent's tools, so that
/// [`effect_of`] knows.
pub const TOOL_WIRED: &str = "#tool";

/// Nodes that feed `id` by value wires (events and behaviors), and those
/// that feed them, and so on.
pub fn upstream<'a>(id: &str, nodes: &'a [Node], wires: &[Wire]) -> Vec<&'a Node> {
    let mut seen: Vec<&str> = vec![id];
    let mut todo = vec![id.to_owned()];
    let mut out = vec![];
    while let Some(cur) = todo.pop() {
        for w in wires {
            if w.from.port == "tool" || w.from.port == "memory" {
                continue;
            }
            if w.to.iter().any(|t| t.node == cur) && !seen.contains(&w.from.node.as_str())
                && let Some(n) = nodes.iter().find(|n| n.id == w.from.node)
            {
                seen.push(&n.id);
                out.push(n);
                todo.push(n.id.clone());
            }
        }
    }
    out
}

/// Whether a person's yes to an Approval node comes before `id` on a
/// wire: a yes answer's output, not its timeout, its `answer` or a no.
/// For warnings only: what lets a command run is the yes its values carry.
pub fn approved_upstream(id: &str, nodes: &[Node], wires: &[Wire]) -> bool {
    let mut seen: Vec<String> = vec![id.to_owned()];
    let mut todo = vec![id.to_owned()];
    while let Some(cur) = todo.pop() {
        for w in wires.iter().filter(|w| w.from.port != "tool" && w.from.port != "memory" && w.to.iter().any(|t| t.node == cur)) {
            let Some(n) = nodes.iter().find(|n| n.id == w.from.node) else { continue };
            if n.kind == Kind::Approval {
                if yes_answers(n).contains(&w.from.port) {
                    return true;
                }
                continue;
            }
            if !seen.contains(&n.id) {
                seen.push(n.id.clone());
                todo.push(n.id.clone());
            }
        }
    }
    false
}

/// The runtime's own commands, which no flow may run: a flow that could
/// answer its own questions or grant itself more would need no person.
pub fn own_command(command: &str) -> bool {
    command.starts_with("flow.")
}

/// Whether what reaches a node can come from somewhere anyone could have
/// written: an app's event, setting or answer, a program, an agent. The
/// first such node is named.
pub fn untrusted_source(id: &str, nodes: &[Node], wires: &[Wire]) -> Option<String> {
    upstream(id, nodes, wires).into_iter().find(|n| matches!(n.kind, Kind::Event | Kind::Setting | Kind::Command | Kind::Program | Kind::Agent)).map(|n| n.id.clone())
}

fn warn(nodes: &[Node], wires: &[Wire], catalog: &dyn Catalog) -> Vec<Warning> {
    let mut out = vec![];
    for agent in nodes.iter().filter(|n| n.kind == Kind::Agent) {
        let Some(source) = untrusted_source(&agent.id, nodes, wires) else { continue };
        for w in wires.iter().filter(|w| w.from.port == "tool") {
            for t in w.to.iter().filter(|t| t.node == agent.id && t.port == "tools") {
                let Some(tool) = nodes.iter().find(|n| n.id == w.from.node) else { continue };
                let effect = effect_of(tool, catalog);
                if matches!(effect, Some(Effect::Change | Effect::Outward)) {
                    out.push(Warning {
                        from: Some(w.from.clone()),
                        to: Some(t.clone()),
                        node: None,
                        text: format!(
                            "{} reads what {source} gives, which anyone could have written, and can use {}, which {}. Readers shouldn't act: let one agent read and sum up with no tools, and a second one with the tools see only its summary.",
                            agent.id,
                            tool.id,
                            if effect == Some(Effect::Outward) { "sends, posts or deletes for good" } else { "changes things" }
                        ),
                    });
                }
            }
        }
    }
    for n in nodes.iter().filter(|n| n.kind == Kind::Command) {
        let asks = n.text("ask") == Some("each time");
        let approved = approved_upstream(&n.id, nodes, wires);
        if effect_of(n, catalog) == Some(Effect::Outward) && !asks && !approved {
            out.push(Warning { from: None, to: None, node: Some(n.id.clone()), text: format!("{} reaches other people or can't be undone, and no Approval comes before it: it will ask you each time it runs.", n.id) });
        }
    }
    out
}

/// The newest template format this runtime reads.
pub const VERSION: i64 = 1;

/// What the runtime knows of the apps: their commands' and events' types,
/// from `neo list` (or kept from when the app last ran).
pub trait Catalog {
    fn command(&self, name: &str) -> Option<CommandSchema>;
    /// An event's fields, or none if the app is not known.
    fn event(&self, name: &str) -> Option<Vec<Param>>;
}

/// A command's arguments, answer and effect.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandSchema {
    /// None for a command whose arguments are only described for people.
    pub params: Option<Vec<Param>>,
    pub result: Option<Type>,
    pub effect: Option<Effect>,
}

/// Knows nothing: every app's ports are taken as they are written.
pub struct NoCatalog;

impl Catalog for NoCatalog {
    fn command(&self, _: &str) -> Option<CommandSchema> {
        None
    }

    fn event(&self, _: &str) -> Option<Vec<Param>> {
        None
    }
}

/// Apps' schemas as `neo list commands|events APP` gives them.
#[derive(Clone, Debug, Default)]
pub struct Schemas {
    pub commands: HashMap<String, CommandSchema>,
    pub events: HashMap<String, Vec<Param>>,
}

impl Schemas {
    /// Adds an app's lists, as JSON from its socket.
    pub fn add(&mut self, commands: &Value, events: &Value) {
        let params = |v: &Value| -> Option<Vec<Param>> {
            v.as_array()?
                .iter()
                .map(|p| Some(Param { name: p["name"].as_str()?.to_owned(), ty: schema::parse_type(p["type"].as_str()?).ok()?, optional: p["optional"].as_bool().unwrap_or(false), target: p["target"].as_bool().unwrap_or(true) }))
                .collect()
        };
        for c in commands.as_array().into_iter().flatten() {
            let Some(name) = c["name"].as_str() else { continue };
            let result = c["result"].as_str().and_then(|r| schema::parse_type(r).ok());
            let effect = c["effect"].as_str().and_then(Effect::parse);
            self.commands.insert(name.to_owned(), CommandSchema { params: params(&c["params"]), result, effect });
        }
        for e in events.as_array().into_iter().flatten() {
            if let (Some(name), Some(ps)) = (e["name"].as_str(), params(&e["params"])) {
                self.events.insert(name.to_owned(), ps);
            }
        }
    }
}

impl Catalog for Schemas {
    fn command(&self, name: &str) -> Option<CommandSchema> {
        self.commands.get(name).cloned()
    }

    fn event(&self, name: &str) -> Option<Vec<Param>> {
        self.events.get(name).cloned()
    }
}

/// A node's ports, and whether ports not listed may be wired (an app not
/// known yet, a program's inputs).
#[derive(Clone, Debug, Default)]
pub struct Ports {
    pub ins: Vec<Port>,
    pub outs: Vec<Port>,
    /// Inputs of other names are taken, as `any` events.
    pub open_ins: bool,
    /// Outputs of other names are taken, as `any` events.
    pub open_outs: bool,
}

impl Ports {
    pub fn input(&self, name: &str) -> Option<Port> {
        self.ins.iter().find(|p| p.name == name).cloned().or_else(|| self.open_ins.then(|| port(name, Flow::Event, Type::Any)))
    }

    pub fn output(&self, name: &str) -> Option<Port> {
        self.outs.iter().find(|p| p.name == name).cloned().or_else(|| self.open_outs.then(|| port(name, Flow::Event, Type::Any)))
    }
}

/// A node's ports, from its kind, its settings and the apps' schemas.
pub fn ports(node: &Node, catalog: &dyn Catalog) -> Ports {
    use Flow::{Behavior as B, Event as E};
    let any = Type::Any;
    let mut p = Ports::default();
    match node.kind {
        Kind::Manual => p.outs = vec![port("out", E, any)],
        Kind::Timer => p.outs = vec![port("tick", E, Type::Time)],
        Kind::Event => match node.text("event").and_then(|e| catalog.event(e)) {
            Some(fields) => {
                p.outs = fields.iter().map(|f| port(&f.name, E, f.ty.clone())).collect();
                p.outs.push(port("event", E, Type::Record(fields)));
            }
            None => {
                p.outs = vec![port("event", E, any)];
                p.open_outs = true;
            }
        },
        Kind::Command => {
            let schema = node.text("command").and_then(|c| catalog.command(c));
            p.ins.push(port("trigger", E, Type::Any));
            match schema.as_ref().and_then(|s| s.params.clone()) {
                Some(params) => p.ins.extend(params.iter().map(|a| port(&a.name, E, a.ty.clone()))),
                None => p.open_ins = true,
            }
            let result = match &schema {
                Some(s) => s.result.clone().unwrap_or(Type::Bool),
                None => any,
            };
            p.outs = vec![port("result", E, result), port("error", E, Type::Text), port("tool", Flow::Slot, Type::Any)];
        }
        Kind::Setting => p.outs = vec![port("value", B, any)],
        Kind::Program => {
            p.ins = vec![port("trigger", E, Type::Any), port("args", E, Type::List(Box::new(Type::Text))), port("stdin", E, Type::Text)];
            p.open_ins = true;
            p.outs = vec![
                port("done", E, schema::parse_type("{exit: integer, stdout: text, stderr: text}").expect("a type")),
                port("stdout", E, Type::Text),
                port("lines", E, Type::List(Box::new(Type::Text))),
                port("json", E, Type::Json),
                port("exit", E, Type::Integer),
                port("error", E, Type::Text),
                port("tool", Flow::Slot, Type::Any),
            ];
        }
        Kind::Agent => {
            p.ins = vec![port("trigger", E, Type::Any), port("prompt", E, Type::Text), port("attachments", E, Type::List(Box::new(Type::Any))), port("tools", Flow::Slot, Type::Any), port("memory", Flow::Slot, Type::Any)];
            p.outs = vec![port("answer", E, Type::Text), port("transcript", E, Type::Json), port("stopped-why", E, Type::Text), port("error", E, Type::Text)];
        }
        Kind::Approval => {
            p.ins = vec![port("value", E, Type::Any), port("question", E, Type::Text)];
            p.outs = answers(node).iter().map(|a| port(a, E, Type::Any)).collect();
            p.outs.push(port("timeout", E, Type::Any));
            p.outs.push(port("answer", E, schema::parse_type("{answer: text, by: text, fields: json}").expect("a type")));
        }
        Kind::Memory => p.outs = vec![port("memory", Flow::Slot, Type::Any), port("blocks", B, Type::Json)],
        Kind::Map => {
            p.ins = vec![port("in", E, any.clone())];
            let out = if node.settings.contains_key("template") { Type::Text } else { any };
            p.outs = vec![port("out", E, out)];
        }
        Kind::Filter | Kind::Delay | Kind::Debounce => {
            p.ins = vec![port("in", E, any.clone())];
            p.outs = vec![port("out", E, any)];
        }
        Kind::Merge => {
            p.ins = ["a", "b", "c", "d"].iter().map(|n| port(n, E, Type::Any)).collect();
            p.outs = vec![port("out", E, any)];
        }
        Kind::Fold => {
            p.ins = vec![port("in", E, any.clone())];
            let ty = match node.text("op").unwrap_or("count") {
                "count" => Type::Integer,
                "sum" => Type::Number,
                "collect" => Type::List(Box::new(Type::Any)),
                _ => any,
            };
            p.outs = vec![port("value", B, ty.clone()), port("changed", E, ty)];
        }
        Kind::Hold => {
            p.ins = vec![port("in", E, any.clone())];
            p.outs = vec![port("value", B, any)];
        }
        Kind::Snapshot => {
            p.ins = vec![port("in", E, any.clone()), port("of", B, any.clone())];
            p.outs = vec![port("out", E, any)];
        }
        Kind::Gate => {
            p.ins = vec![port("in", E, any.clone()), port("open", B, Type::Bool)];
            p.outs = vec![port("out", E, any)];
        }
    }
    p
}

/// Whether a value of type `from` may go into a port of type `to`.
pub fn fits(from: &Type, to: &Type) -> bool {
    use Type::*;
    match (from, to) {
        (_, Any | Json) | (Any | Json, _) => true,
        (Integer, Number) => true,
        (Path | Image | File | Url | Time | OneOf(_) | Integer | Number | Bool, Text) => true,
        (Image | File, Path) | (Path, Image | File) => true,
        (OneOf(a), OneOf(b)) => a.iter().all(|w| b.contains(w)),
        (List(a), List(b)) => fits(a, b),
        (Record(a), Record(b)) => b.iter().all(|want| match a.iter().find(|f| f.name == want.name) {
            Some(got) => fits(&got.ty, &want.ty) && (want.optional || !got.optional),
            None => want.optional,
        }),
        (a, b) => a == b,
    }
}

/// Reads a template from TOML text, filling its parameters from `bound`
/// (and their defaults), and checks it against what `catalog` knows.
pub fn read(text: &str, bound: &Map<String, Value>, catalog: &dyn Catalog) -> Result<Template, Vec<String>> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| vec![format!("not TOML: {}", e.to_string().trim())])?;
    let root = to_json(doc.as_item());
    let mut problems = vec![];
    let version = root.get("version").and_then(Value::as_i64).unwrap_or(1);
    if version > VERSION {
        return Err(vec![format!("it is written for version {version} of Neo Flow's templates, and this runtime reads up to {VERSION}: update neo-flow")]);
    }
    let title = root.get("name").and_then(Value::as_str).unwrap_or("").to_owned();

    // Parameters, then what fills them.
    let mut params = vec![];
    let mut values = Map::new();
    if let Some(Value::Object(ps)) = root.get("params") {
        for (name, decl) in ps {
            let ty = match decl.get("type").and_then(Value::as_str).unwrap_or("any") {
                // A model's name, until agents come.
                "model" => Type::Text,
                t => match schema::parse_type(t) {
                    Ok(t) => t,
                    Err(e) => {
                        problems.push(format!("parameter {name}: {e}"));
                        continue;
                    }
                },
            };
            let default = decl.get("default").cloned();
            match bound.get(name).or(default.as_ref()) {
                Some(v) => match ty.coerce(v) {
                    Ok(v) => {
                        values.insert(name.clone(), v);
                    }
                    Err(e) => problems.push(format!("parameter {name} should be {e}")),
                },
                None => problems.push(format!("parameter {name} has no value and no default")),
            }
            params.push(ParamDecl { name: name.clone(), ty, default, help: decl.get("help").and_then(Value::as_str).unwrap_or("").to_owned() });
        }
    }
    if let Some(extra) = bound.keys().find(|k| !params.iter().any(|p| &p.name == *k)) {
        problems.push(format!("it has no parameter {extra}"));
    }

    let mut nodes: Vec<Node> = vec![];
    for (i, n) in root.get("node").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let Some(table) = n.as_object() else {
            problems.push(format!("node {} is not a table", i + 1));
            continue;
        };
        let Some(id) = table.get("id").and_then(Value::as_str).filter(|id| valid_id(id)) else {
            problems.push(format!("node {} needs an id of letters, digits, - and _", i + 1));
            continue;
        };
        if nodes.iter().any(|n| n.id == id) {
            problems.push(format!("two nodes are called {id}"));
            continue;
        }
        let Some(kind) = table.get("kind").and_then(Value::as_str).and_then(|k| KINDS.iter().find(|(w, _)| *w == k)).map(|(_, k)| *k) else {
            problems.push(format!("node {id}: kind should be one of {}", KINDS.iter().map(|(w, _)| *w).collect::<Vec<_>>().join(", ")));
            continue;
        };
        let mut settings = Map::new();
        for (k, v) in table {
            if !matches!(k.as_str(), "id" | "kind" | "concurrency" | "on-restart") {
                settings.insert(k.clone(), put_params(v, &values));
            }
        }
        let concurrency = match table.get("concurrency") {
            None => Concurrency::Queue,
            Some(Value::String(s)) if s == "queue" => Concurrency::Queue,
            Some(Value::String(s)) if s == "drop" => Concurrency::Drop,
            Some(Value::String(s)) if s == "latest" => Concurrency::Latest,
            Some(Value::Number(n)) if n.as_u64().is_some_and(|n| n >= 1) => Concurrency::Parallel(n.as_u64().unwrap_or(1) as usize),
            Some(other) => {
                problems.push(format!("node {id}: concurrency should be queue, drop, latest or a number of runs side by side, not {other}"));
                Concurrency::Queue
            }
        };
        let on_restart = match table.get("on-restart").and_then(Value::as_str) {
            None | Some("retry") => OnRestart::Retry,
            Some("fail") => OnRestart::Fail,
            Some(other) => {
                problems.push(format!("node {id}: on-restart should be retry or fail, not {other}"));
                OnRestart::Retry
            }
        };
        let node = Node { id: id.to_owned(), kind, settings, concurrency, on_restart };
        problems.extend(check_settings(&node, catalog));
        nodes.push(node);
    }
    if !nodes.iter().any(|n| n.kind.source()) {
        problems.push("it has no node a run can start at: an event, a timer or a manual node".into());
    }

    let all_ports: BTreeMap<&str, Ports> = nodes.iter().map(|n| (n.id.as_str(), ports(n, catalog))).collect();
    let mut wires = vec![];
    let mut fed: HashMap<PortRef, PortRef> = HashMap::new();
    for (i, w) in root.get("wire").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let from = match w.get("from").and_then(Value::as_str).map(PortRef::parse) {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                problems.push(format!("wire {}: {e}", i + 1));
                continue;
            }
            None => {
                problems.push(format!("wire {} has no from", i + 1));
                continue;
            }
        };
        let to: Vec<String> = match w.get("to") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
            _ => {
                problems.push(format!("wire {} from {from} has no to", i + 1));
                continue;
            }
        };
        let Some(out) = all_ports.get(from.node.as_str()).map(|p| p.output(&from.port)) else {
            problems.push(format!("wire from {from}: there is no node {}", from.node));
            continue;
        };
        let Some(out) = out else {
            let names = all_ports[from.node.as_str()].outs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
            problems.push(format!("wire from {from}: {} has no output {} (it has {names})", from.node, from.port));
            continue;
        };
        let mut targets = vec![];
        for t in to {
            let t = match PortRef::parse(&t) {
                Ok(t) => t,
                Err(e) => {
                    problems.push(format!("wire from {from}: {e}"));
                    continue;
                }
            };
            let Some(ports) = all_ports.get(t.node.as_str()) else {
                problems.push(format!("wire from {from} to {t}: there is no node {}", t.node));
                continue;
            };
            let Some(inp) = ports.input(&t.port) else {
                let names = ports.ins.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
                problems.push(format!("wire from {from} to {t}: {} has no input {} ({})", t.node, t.port, if names.is_empty() { "it takes none".to_owned() } else { format!("it has {names}") }));
                continue;
            };
            if out.flow != inp.flow {
                let how = match (out.flow, inp.flow) {
                    (Flow::Slot, _) => "a tool or a memory goes into an agent's tools or memory",
                    (_, Flow::Slot) => "only a command, a program or a memory goes into a slot, by its tool or memory port",
                    (Flow::Event, _) => "put a hold node between them to keep its latest value",
                    (Flow::Behavior, _) => "read it when something happens with a snapshot node",
                };
                problems.push(format!("wire from {from} to {t}: {from} is {} and {t} takes {}; {how}", out.flow.word(), inp.flow.word()));
                continue;
            }
            if !fits(&out.ty, &inp.ty) {
                problems.push(format!("wire from {from} to {t}: {from} gives {} and {t} takes {}", out.ty.describe(), inp.ty.describe()));
                continue;
            }
            if inp.flow == Flow::Slot {
                let from_kind = nodes.iter().find(|n| n.id == from.node).map(|n| n.kind);
                let fits_slot = match t.port.as_str() {
                    "tools" => from_kind.is_some_and(Kind::tool),
                    "memory" => from_kind == Some(Kind::Memory),
                    _ => false,
                };
                if !fits_slot {
                    problems.push(format!("wire from {from} to {t}: {} takes {}", t.port, if t.port == "tools" { "commands and programs, by their tool port" } else { "memory nodes" }));
                    continue;
                }
                targets.push(t);
                continue;
            }
            if let Some(other) = fed.get(&t) {
                problems.push(format!("{t} is fed by both {other} and {from}; put a merge node before it"));
                continue;
            }
            fed.insert(t.clone(), from.clone());
            targets.push(t);
        }
        wires.push(Wire { from, to: targets });
    }
    // Behavior inputs a node can't go without.
    for n in &nodes {
        let needs: &[&str] = match n.kind {
            Kind::Snapshot => &["in", "of"],
            Kind::Gate => &["in", "open"],
            Kind::Agent if !n.settings.contains_key("prompt") => &["prompt"],
            _ => &[],
        };
        for want in needs {
            let r = PortRef { node: n.id.clone(), port: (*want).to_owned() };
            if !fed.contains_key(&r) {
                problems.push(format!("{r} is not wired"));
            }
        }
    }
    // A program an agent uses as a tool acts as the model says.
    for w in &wires {
        if w.from.port == "tool" && w.to.iter().any(|t| t.port == "tools")
            && let Some(n) = nodes.iter_mut().find(|n| n.id == w.from.node && n.kind == Kind::Program)
        {
            n.settings.insert(TOOL_WIRED.into(), Value::Bool(true));
        }
    }
    let limits = Limits { run: root.get("limits").and_then(|l| l.get("run-seconds")).and_then(Value::as_f64).filter(|s| *s > 0.0).map_or(Limits::default().run, Duration::from_secs_f64) };
    let warnings = warn(&nodes, &wires, catalog);
    if problems.is_empty() { Ok(Template { title, version, params, needs: root.get("needs").cloned().unwrap_or(Value::Null), nodes, wires, limits, warnings }) } else { Err(problems) }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `$folder` and `${folder}` in strings, put in from the parameters. A
/// string that is only `$name` takes the parameter's value as it is.
fn put_params(v: &Value, params: &Map<String, Value>) -> Value {
    match v {
        Value::String(s) => {
            if let Some(name) = s.strip_prefix('$').filter(|n| valid_id(n))
                && let Some(p) = params.get(name)
            {
                return p.clone();
            }
            let mut out = s.clone();
            for (name, p) in params {
                let text = p.as_str().map_or_else(|| p.to_string(), str::to_owned);
                out = out.replace(&format!("${{{name}}}"), &text);
            }
            Value::String(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| put_params(v, params)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), put_params(v, params))).collect()),
        other => other.clone(),
    }
}

/// What a node of its kind must say.
fn check_settings(n: &Node, catalog: &dyn Catalog) -> Vec<String> {
    let mut out = vec![];
    let id = &n.id;
    let need_text = |key: &str, out: &mut Vec<String>| {
        if n.text(key).is_none_or(str::is_empty) {
            out.push(format!("node {id}: a {} node needs {key}", n.kind.word()));
        }
    };
    match n.kind {
        Kind::Event => {
            need_text("event", &mut out);
            if let Some(e) = n.text("event")
                && !e.contains('.')
            {
                out.push(format!("node {id}: event should be app.name, as recorder.screenshot-saved"));
            }
        }
        Kind::Command => {
            need_text("command", &mut out);
            if n.text("command").is_some_and(own_command) {
                out.push(format!("node {id}: a flow can't run Neo Flow's own commands: it could answer its own questions, or grant itself more"));
            }
            if let Some(name) = n.text("command") {
                let schema = catalog.command(name);
                if let (Some(args), Some(params)) = (n.settings.get("args"), schema.as_ref().and_then(|s| s.params.as_ref())) {
                    match args {
                        Value::Object(m) => {
                            for (k, v) in m {
                                match params.iter().find(|p| &p.name == k) {
                                    Some(p) => {
                                        if let Err(e) = p.ty.coerce(v) {
                                            out.push(format!("node {id}: {name}'s argument {k} should be {e}"));
                                        }
                                    }
                                    None => out.push(format!("node {id}: {name} has no argument {k}; it takes {}", params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", "))),
                                }
                            }
                        }
                        _ => out.push(format!("node {id}: args should be a table of the command's arguments by name")),
                    }
                }
            }
        }
        Kind::Setting => {
            need_text("app", &mut out);
            need_text("setting", &mut out);
        }
        Kind::Program => {
            match n.settings.get("argv") {
                Some(Value::Array(a)) if !a.is_empty() && a.iter().all(Value::is_string) => {}
                _ => out.push(format!("node {id}: a program node needs argv, a list of the program and its arguments")),
            }
            if n.settings.get("effect").is_some_and(|e| e.as_str().and_then(Effect::parse).is_none()) {
                out.push(format!("node {id}: effect should be read, change or outward (what the program does: only looks, changes things here, or reaches other people or can't be undone)"));
            }
        }
        Kind::Timer => {
            let every = n.seconds("every");
            let at = n.text("at");
            match (every, at) {
                (Some(d), None) if d >= Duration::from_millis(100) => {}
                (None, Some(at)) if parse_at(at).is_some() => {}
                _ => out.push(format!("node {id}: a timer needs every (seconds, 0.1 or more) or at (\"HH:MM\"), one of them")),
            }
        }
        Kind::Delay | Kind::Debounce => {
            if n.seconds("seconds").is_none() {
                out.push(format!("node {id}: a {} node needs seconds", n.kind.word()));
            }
        }
        Kind::Fold => {
            if let Some(op) = n.text("op")
                && !matches!(op, "count" | "sum" | "collect" | "last")
            {
                out.push(format!("node {id}: op should be count, sum, collect or last"));
            }
        }
        Kind::Filter => {
            let tests = ["equals", "not", "matches", "above", "below", "exists"];
            if !tests.iter().any(|t| n.settings.contains_key(*t)) {
                out.push(format!("node {id}: a filter needs one of {}", tests.join(", ")));
            }
        }
        Kind::Map => {
            if !["pick", "template", "value"].iter().any(|t| n.settings.contains_key(*t)) {
                out.push(format!("node {id}: a map needs pick, template or value"));
            }
        }
        Kind::Agent => {
            let backend = n.text("backend").unwrap_or("claude-code");
            if !BACKENDS.contains(&backend) {
                out.push(format!("node {id}: backend should be one of {}", BACKENDS.join(", ")));
            }
            if let Some(v) = n.settings.get("turns")
                && v.as_u64().is_none_or(|t| t == 0)
            {
                out.push(format!("node {id}: turns should be a whole number above 0"));
            }
        }
        Kind::Approval => {
            if let Some(a) = n.settings.get("answers") {
                let words: Vec<&str> = a.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                if words.is_empty() || a.as_array().is_some_and(|a| a.len() != words.len()) {
                    out.push(format!("node {id}: answers should be a list of words, as [\"allow\", \"deny\"]"));
                } else if let Some(bad) = words.iter().find(|w| !valid_id(w) || matches!(**w, "timeout" | "answer")) {
                    out.push(format!("node {id}: “{bad}” can't be an answer: use letters, digits, - and _, and not timeout or answer"));
                }
            }
            if let Some(y) = n.settings.get("yes") {
                let all = answers(n);
                let words: Vec<&str> = y.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                if y.as_array().is_none_or(|a| a.len() != words.len()) {
                    out.push(format!("node {id}: yes should be a list of the answers that mean yes, as [\"allow\"]"));
                } else if let Some(bad) = words.iter().find(|w| !all.iter().any(|a| a == *w)) {
                    out.push(format!("node {id}: yes names “{bad}”, which is not one of its answers ({})", all.join(", ")));
                }
            }
            if let Some(f) = n.settings.get("fields") {
                match f.as_object() {
                    Some(m) => {
                        for (k, t) in m {
                            if t.as_str().is_none_or(|t| schema::parse_type(t.trim_end_matches('?')).is_err()) {
                                out.push(format!("node {id}: field {k} should be a type, as \"text\" or \"text?\" for one that may be left empty"));
                            }
                        }
                    }
                    None => out.push(format!("node {id}: fields should be a table of name = type")),
                }
            }
            if n.settings.contains_key("timeout") && n.seconds("timeout").is_none_or(|d| d.is_zero()) {
                out.push(format!("node {id}: timeout should be a number of seconds above 0"));
            }
        }
        Kind::Memory => {
            if let Some(b) = n.settings.get("blocks")
                && !b.as_object().is_some_and(|m| m.values().all(Value::is_string))
            {
                out.push(format!("node {id}: blocks should be a table of name = \"text\""));
            }
        }
        Kind::Manual | Kind::Merge | Kind::Hold | Kind::Snapshot | Kind::Gate => {}
    }
    if n.kind == Kind::Command
        && let Some(ask) = n.text("ask")
        && ask != "each time"
    {
        out.push(format!("node {id}: ask should be \"each time\", or left out"));
    }
    out
}

/// `07:30` as hours and minutes.
pub fn parse_at(at: &str) -> Option<(u32, u32)> {
    let (h, m) = at.split_once(':')?;
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// A TOML item as JSON.
pub fn to_json(item: &toml_edit::Item) -> Value {
    use toml_edit::Item;
    match item {
        Item::None => Value::Null,
        Item::Value(v) => value_json(v),
        Item::Table(t) => Value::Object(t.iter().map(|(k, v)| (k.to_owned(), to_json(v))).collect()),
        Item::ArrayOfTables(a) => Value::Array(a.iter().map(|t| Value::Object(t.iter().map(|(k, v)| (k.to_owned(), to_json(v))).collect())).collect()),
    }
}

fn value_json(v: &toml_edit::Value) -> Value {
    use toml_edit::Value as T;
    match v {
        T::String(s) => json!(s.value()),
        T::Integer(i) => json!(i.value()),
        T::Float(f) => json!(f.value()),
        T::Boolean(b) => json!(b.value()),
        T::Datetime(d) => json!(d.value().to_string()),
        T::Array(a) => Value::Array(a.iter().map(value_json).collect()),
        T::InlineTable(t) => Value::Object(t.iter().map(|(k, v)| (k.to_owned(), value_json(v))).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Schemas {
        let mut s = Schemas::default();
        s.add(
            &json!([
                { "name": "files.rename", "params": [{ "name": "path", "type": "path", "optional": false }, { "name": "name", "type": "text", "optional": false }], "result": null, "effect": "change" },
                { "name": "calc.evaluate", "params": [{ "name": "expression", "type": "text", "optional": false }], "result": "number", "effect": "read" },
                { "name": "mail.send", "params": [{ "name": "to", "type": "text", "optional": false }, { "name": "subject", "type": "text", "optional": false }, { "name": "body", "type": "text", "optional": true }], "result": null, "effect": "outward" },
            ]),
            &json!([{ "name": "recorder.screenshot-saved", "params": [{ "name": "path", "type": "image", "optional": false }, { "name": "bytes", "type": "integer", "optional": false }] }]),
        );
        s
    }

    fn problems(text: &str) -> Vec<String> {
        read(text, &Map::new(), &catalog()).err().unwrap_or_default()
    }

    const GOOD: &str = r#"
name = "Name my screenshots"
version = 1

[params]
folder = { type = "path", default = "~/Pictures" }

[needs]
commands = ["files.rename"]

[[node]]
id = "shot"
kind = "event"
event = "recorder.screenshot-saved"

[[node]]
id = "name"
kind = "map"
template = "shot-{bytes}"

[[node]]
id = "rename"
kind = "command"
command = "files.rename"
concurrency = "latest"

[[node]]
id = "count"
kind = "fold"

[[node]]
id = "every"
kind = "snapshot"

[[wire]]
from = "shot.path"
to = ["rename.path"]

[[wire]]
from = "shot.event"
to = ["name.in", "count.in", "every.in"]

[[wire]]
from = "name.out"
to = "rename.name"

[[wire]]
from = "count.value"
to = "every.of"

[layout]
shot = [0, 0]
"#;

    #[test]
    fn a_template_is_read_with_its_parameters() {
        let t = read(GOOD, &Map::new(), &catalog()).unwrap();
        assert_eq!(t.title, "Name my screenshots");
        assert_eq!(t.nodes.len(), 5);
        assert_eq!(t.nodes[2].concurrency, Concurrency::Latest);
        assert_eq!(t.wires[1].to.len(), 3);
        assert_eq!(t.params[0].default, Some(json!("~/Pictures")));
        assert_eq!(t.needs["commands"], json!(["files.rename"]));
        let bound = Map::from_iter([("folder".to_owned(), json!("/tmp/x"))]);
        let t = read(&GOOD.replace("template = \"shot-{bytes}\"", "template = \"$folder/{bytes}\"\nwhole = \"$folder\""), &bound, &catalog()).unwrap();
        assert_eq!(t.nodes[1].settings["template"], json!("$folder/{bytes}"), "only whole $name or ${{name}} is put in");
        assert_eq!(t.nodes[1].settings["whole"], json!("/tmp/x"));
    }

    #[test]
    fn mistakes_are_said_plainly() {
        let p = problems(&GOOD.replace("to = \"rename.name\"", "to = \"rename.title\""));
        assert_eq!(p, ["wire from name.out to rename.title: rename has no input title (it has trigger, path, name)"]);
        let p = problems(&GOOD.replace("from = \"shot.path\"", "from = \"shot.bytes\""));
        assert_eq!(p, ["wire from shot.bytes to rename.path: shot.bytes gives a whole number and rename.path takes a path"]);
        let p = problems(&GOOD.replace("to = \"every.of\"", "to = \"rename.name\""));
        assert!(p.iter().any(|p| p.contains("count.value is a behavior and rename.name takes an event; read it when something happens with a snapshot node")), "{p:?}");
        assert!(p.iter().any(|p| p == "every.of is not wired"), "{p:?}");
        let p = problems(&GOOD.replace("to = [\"name.in\", \"count.in\", \"every.in\"]", "to = [\"name.in\", \"count.in\", \"every.in\", \"every.of\"]"));
        assert!(p.iter().any(|p| p.contains("shot.event is an event and every.of takes a behavior; put a hold node between them")), "{p:?}");
        let p = problems(&GOOD.replace("kind = \"fold\"", "kind = \"folder\""));
        assert!(p[0].starts_with("node count: kind should be one of event, command"), "{p:?}");
        let p = problems(&GOOD.replace("from = \"name.out\"", "from = \"nobody.out\""));
        assert_eq!(p, ["wire from nobody.out: there is no node nobody"]);
        let p = problems(&GOOD.replace("id = \"name\"", "id = \"shot\""));
        assert!(p.contains(&"two nodes are called shot".to_owned()), "{p:?}");
        let p = problems(&GOOD.replace("command = \"files.rename\"", "command = \"files.rename\"\nargs = { into = 1 }"));
        assert_eq!(p, ["node rename: files.rename has no argument into; it takes path, name"]);
        let p = problems("version = 9\n");
        assert!(p[0].contains("version 9"), "{p:?}");
        let p = problems("[[node]]\nid = \"m\"\nkind = \"map\"\npick = \"a\"\n");
        assert_eq!(p, ["it has no node a run can start at: an event, a timer or a manual node"]);
        let p = problems(&format!("{GOOD}\n[[wire]]\nfrom = \"shot.path\"\nto = \"rename.path\"\n"));
        assert_eq!(p, ["rename.path is fed by both shot.path and shot.path; put a merge node before it"]);
        let p = read(GOOD, &Map::from_iter([("nope".to_owned(), json!(1))]), &catalog()).unwrap_err();
        assert_eq!(p, ["it has no parameter nope"]);
        assert!(problems("[[node]\n").first().unwrap().starts_with("not TOML"));
    }

    #[test]
    fn an_app_not_known_yet_is_taken_as_written() {
        let t = read(
            "[[node]]\nid = \"e\"\nkind = \"event\"\nevent = \"later.happened\"\n[[node]]\nid = \"c\"\nkind = \"command\"\ncommand = \"later.do\"\n[[wire]]\nfrom = \"e.what\"\nto = \"c.thing\"\n",
            &Map::new(),
            &NoCatalog,
        )
        .unwrap();
        assert_eq!(t.wires[0].to[0].port, "thing");
    }

    #[test]
    fn types_fit_as_a_person_would_expect() {
        let t = |s: &str| schema::parse_type(s).unwrap();
        assert!(fits(&t("integer"), &t("number")));
        assert!(!fits(&t("number"), &t("integer")));
        assert!(fits(&t("image"), &t("path")));
        assert!(fits(&t("path"), &t("text")));
        assert!(!fits(&t("text"), &t("path")));
        assert!(fits(&t("{a: integer, b: text}"), &t("{a: number}")));
        assert!(!fits(&t("{a?: integer}"), &t("{a: number}")));
        assert!(fits(&t("a|b"), &t("a|b|c")));
        assert!(!fits(&t("a|z"), &t("a|b|c")));
    }

    #[test]
    fn timers_say_when() {
        let tpl = |s: &str| problems(&format!("[[node]]\nid = \"t\"\nkind = \"timer\"\n{s}\n"));
        assert!(tpl("every = 5").is_empty());
        assert!(tpl("at = \"07:30\"").is_empty());
        assert_eq!(tpl("at = \"25:00\""), ["node t: a timer needs every (seconds, 0.1 or more) or at (\"HH:MM\"), one of them"]);
        assert_eq!(tpl(""), ["node t: a timer needs every (seconds, 0.1 or more) or at (\"HH:MM\"), one of them"]);
    }

    const AGENT: &str = r#"
name = "Read a page"
[[node]]
id = "go"
kind = "manual"
[[node]]
id = "fetch"
kind = "program"
argv = ["cat", "page.html"]
[[node]]
id = "reader"
kind = "agent"
prompt = "Read this: {prompt}"
[[node]]
id = "send"
kind = "command"
command = "mail.send"
[[node]]
id = "notes"
kind = "memory"
[[wire]]
from = "go.out"
to = "fetch.trigger"
[[wire]]
from = "fetch.stdout"
to = "reader.prompt"
[[wire]]
from = "send.tool"
to = "reader.tools"
[[wire]]
from = "notes.memory"
to = "reader.memory"
"#;

    #[test]
    fn tools_and_memory_go_into_an_agents_slots() {
        let t = read(AGENT, &Map::new(), &catalog()).unwrap();
        let reader = t.nodes.iter().find(|n| n.id == "reader").unwrap();
        let p = ports(reader, &catalog());
        assert_eq!(p.input("tools").unwrap().flow, Flow::Slot);
        assert_eq!(p.outs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["answer", "transcript", "stopped-why", "error"]);
        // Many tools into one slot.
        let two = AGENT.replace("to = \"reader.tools\"", "to = \"reader.tools\"\n[[wire]]\nfrom = \"fetch.tool\"\nto = \"reader.tools\"");
        assert!(read(&two, &Map::new(), &catalog()).is_ok());
        // A value can't go into a slot, nor a memory into tools.
        assert!(problems(&AGENT.replace("from = \"send.tool\"", "from = \"fetch.stdout\"")).iter().any(|p| p.contains("only a command, a program or a memory goes into a slot")), "{:?}", problems(&AGENT.replace("from = \"send.tool\"", "from = \"fetch.stdout\"")));
        assert!(problems(&AGENT.replace("from = \"notes.memory\"\nto = \"reader.memory\"", "from = \"notes.memory\"\nto = \"reader.tools\"")).iter().any(|p| p.contains("tools takes commands and programs")));
        // An agent needs something to be asked.
        assert!(problems(&AGENT.replace("prompt = \"Read this: {prompt}\"\n", "").replace("to = \"reader.prompt\"", "to = \"reader.attachments\"")).contains(&"reader.prompt is not wired".to_owned()));
        assert!(problems(&AGENT.replace("kind = \"agent\"", "kind = \"agent\"\nbackend = \"gpt\"")).iter().any(|p| p.contains("backend should be one of claude-code, anthropic")));
    }

    #[test]
    fn a_reader_agent_with_tools_that_act_is_warned_about() {
        let t = read(AGENT, &Map::new(), &catalog()).unwrap();
        let on_wire: Vec<&Warning> = t.warnings.iter().filter(|w| w.from.as_ref().is_some_and(|f| f.to_string() == "send.tool")).collect();
        assert_eq!(on_wire.len(), 1, "{:?}", t.warnings);
        assert!(on_wire[0].text.contains("reads what fetch gives") && on_wire[0].text.contains("Readers shouldn't act"), "{}", on_wire[0].text);
        assert_eq!(on_wire[0].to.as_ref().unwrap().to_string(), "reader.tools");
        assert!(t.warnings.iter().any(|w| w.node.as_deref() == Some("send") && w.text.contains("ask you each time")));
        // A reader with read-only tools, fed by the person: no warning on its wire.
        let calm = AGENT.replace("command = \"mail.send\"", "command = \"calc.evaluate\"");
        assert!(read(&calm, &Map::new(), &catalog()).unwrap().warnings.is_empty());
        // An approval before the outward command, or ask = "each time": it doesn't say it will ask.
        let asks = AGENT.replace("command = \"mail.send\"", "command = \"mail.send\"\nask = \"each time\"");
        assert!(!read(&asks, &Map::new(), &catalog()).unwrap().warnings.iter().any(|w| w.node.is_some()));
        assert!(problems(&AGENT.replace("command = \"mail.send\"", "command = \"mail.send\"\nask = \"always\"")).iter().any(|p| p.contains("ask should be")));
    }

    #[test]
    fn an_approval_has_an_output_per_answer_and_checks_its_form() {
        let t = "[[node]]\nid = \"go\"\nkind = \"manual\"\n[[node]]\nid = \"ok\"\nkind = \"approval\"\nquestion = \"Go?\"\nanswers = [\"yes\", \"later\", \"no\"]\nfields = { note = \"text?\" }\n[[wire]]\nfrom = \"go.out\"\nto = \"ok.value\"\n";
        let tpl = read(t, &Map::new(), &catalog()).unwrap();
        let outs: Vec<String> = ports(&tpl.nodes[1], &catalog()).outs.iter().map(|p| p.name.clone()).collect();
        assert_eq!(outs, ["yes", "later", "no", "timeout", "answer"]);
        assert!(problems(&t.replace("\"later\"", "\"timeout\"")).iter().any(|p| p.contains("can't be an answer")));
        assert!(problems(&t.replace("\"text?\"", "\"textish\"")).iter().any(|p| p.contains("field note should be a type")));
        let plain = read(&t.replace("answers = [\"yes\", \"later\", \"no\"]\n", ""), &Map::new(), &catalog()).unwrap();
        assert_eq!(ports(&plain.nodes[1], &catalog()).outs[0].name, "allow");
    }

}
