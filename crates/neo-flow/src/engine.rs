//! The runtime: enabled flows, their runs, and the tasks and timers those
//! runs wait on, on one thread that everything else sends to.
//!
//! A run is one thing that started it (an app's event, a timer's tick, a
//! manual start) and everything that follows from it. Values move along
//! wires as occurrences of that run. A node with several event inputs
//! wired fires once each of them has had one in the run; its behavior
//! inputs are read at that moment. Commands and programs are tasks, run on
//! threads of their own: each is logged before it starts and when it ends,
//! and never run again once it has ended.
//!
//! Every firing of a node in a run is numbered, and what it gave is logged
//! under that number. A run left running by a runtime that stopped is
//! played again from what started it: what the log has is taken from it,
//! and only what is missing is worked out or run. A task that had started
//! but not ended is run again, or fails, as its node's `on-restart` says.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::agent::{Backends, Scheduler, ToolResult};
use crate::grants::{self, Budget, Grant, Need};
use crate::graph::{self, Concurrency, Flow, Kind, Node, OnRestart, PortRef, Schemas, Template};
use crate::log::{Log, Outputs};
use crate::nodes::{self, Apps, Inputs};
use crate::secrets::Secrets;
use crate::value::{Trust, V};

mod agents;
mod safety;

pub use safety::Pending;

/// How a request's answer is given back.
pub type Answer = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// What can be asked of the runtime.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    List,
    /// Enables a flow by its file's name, with values for its parameters.
    Enable {
        name: String,
        params: Map<String, Value>,
    },
    Disable {
        name: String,
    },
    /// Starts a run at the flow's manual nodes, with this as their output.
    Start {
        name: String,
        input: Value,
    },
    /// Stops the flow's runs that are going.
    Stop {
        name: String,
    },
    StopAll,
    Status {
        name: String,
    },
    /// One run, or the latest.
    Log {
        name: String,
        run: Option<i64>,
    },
    /// Reads a template file and says what is wrong in it.
    Check {
        path: PathBuf,
    },
    /// Every kind of node there is, for an editor's palette.
    Palette,
    /// Every question waiting for a person.
    Approvals,
    /// The same, with each question's key, which an answer must carry:
    /// only for the people's own apps, never for a flow's programs.
    ApprovalsWithKeys,
    /// A person's answer to one. The socket always gives the question's
    /// `key`; none is only for callers within the runtime's own program.
    Answer {
        id: String,
        answer: String,
        fields: Map<String, Value>,
        by: Option<String>,
        key: Option<String>,
    },
    /// What a flow needs, in plain words, and what it was granted.
    Needs {
        name: String,
    },
    /// Grants a flow what it needs (all of it, or these keys).
    Grant {
        name: String,
        keys: Option<Vec<String>>,
        by: Option<String>,
    },
    /// Every run going, of every flow: for a stop switch.
    Runs,
}

/// What reaches the runtime's thread.
pub enum Input {
    /// A source node fired: an app's event, as `{fields}`.
    Fire {
        instance: String,
        generation: u64,
        node: String,
        value: V,
    },
    /// A setting's value, read again.
    Setting {
        instance: String,
        generation: u64,
        node: String,
        value: V,
    },
    /// A program task's process, to log.
    Started {
        instance: String,
        run: i64,
        node: String,
        n: u32,
        pid: u32,
        argv: Vec<String>,
    },
    /// A task ended.
    Done {
        instance: String,
        run: i64,
        node: String,
        n: u32,
        outputs: Outputs,
    },
    Ask(Request, Answer),
    /// An agent calls one of its tools; the answer goes to `reply`.
    ToolCall {
        instance: String,
        run: i64,
        agent: String,
        tool: String,
        args: Value,
        /// How far what the agent has seen so far can be trusted.
        trust: Trust,
        reply: Sender<ToolResult>,
    },
    /// What an agent call used, for the flow's budget.
    Usage {
        instance: String,
        run: i64,
        node: String,
        n: u32,
        tokens: u64,
        dollars: f64,
        turns: u64,
    },
    /// A run must stop: an agent ran out of its budget.
    StopRun {
        instance: String,
        run: i64,
        why: String,
    },
    /// Ends the runtime, leaving runs as they are in the log.
    Quit,
}

/// Where flows and their logs live, what reaches the apps, and where the
/// runtime's own events go (`run-started`, `run-ended`).
pub struct Config {
    /// The templates: `<name>.flow.toml`.
    pub flows: PathBuf,
    /// Each instance's log and whether it is enabled: `<name>/`.
    pub data: PathBuf,
    pub apps: Arc<dyn Apps>,
    pub emit: Emit,
    /// Where secrets are kept: the keychain.
    pub secrets: Arc<dyn Secrets>,
    /// What runs agents, by name.
    pub backends: Backends,
    /// One queue per backend, shared by every flow.
    pub models: Arc<Scheduler>,
}

impl Config {
    /// The runtime as it runs for real: the keychain, Claude Code and the
    /// Anthropic API, two calls at a time to each (`NEO_FLOW_CALLS` sets
    /// how many).
    pub fn new(flows: PathBuf, data: PathBuf, apps: Arc<dyn Apps>, emit: Emit) -> Self {
        let calls = std::env::var("NEO_FLOW_CALLS").ok().and_then(|n| n.parse::<usize>().ok()).unwrap_or(2);
        let limits = HashMap::from([("claude-code".to_owned(), calls), ("anthropic".to_owned(), calls.max(4))]);
        Self { flows, data, apps, emit, secrets: Arc::new(crate::secrets::Keychain), backends: crate::agent::backends(), models: Arc::new(Scheduler::new(limits)) }
    }
}

/// Where the runtime's events go: their name and fields.
pub type Emit = Box<dyn FnMut(&str, Value) + Send>;

/// A task running or waiting, by its run and firing.
#[derive(Clone)]
struct Task {
    run: i64,
    n: u32,
    inputs: Inputs,
    attempt: i64,
    cancel: Arc<AtomicBool>,
    /// For a call an agent made: where its answer goes. Its outputs go
    /// back to the agent, not along the node's wires.
    reply: Option<Sender<ToolResult>>,
    /// Whether a person said yes to this very call.
    approved: bool,
    /// Whether it is waiting for a person rather than running.
    asking: bool,
    /// Whether a runtime that stopped had started it: an outward one may
    /// have been done already, so it asks again.
    restarted: bool,
}

impl Task {
    fn new(run: i64, n: u32, inputs: Inputs, attempt: i64) -> Self {
        Self { run, n, inputs, attempt, cancel: Arc::new(AtomicBool::new(false)), reply: None, approved: false, asking: false, restarted: false }
    }
}

struct Run {
    started: Instant,
    /// What has reached each node so far, waiting for the rest.
    joins: HashMap<String, Inputs>,
    /// How many times each node has fired.
    fired: HashMap<String, u32>,
    /// Tasks and timers the run waits on.
    outstanding: usize,
    /// Why it went wrong, if a node failed with nothing wired to hear it.
    failed: Option<String>,
    /// Time spent waiting for a person, which doesn't count against its
    /// time limit.
    waited: Duration,
    /// Since when it has been waiting for a person, if it is.
    waiting_since: Option<Instant>,
}

impl Run {
    fn new() -> Self {
        Self { started: Instant::now(), joins: HashMap::new(), fired: HashMap::new(), outstanding: 0, failed: None, waited: Duration::ZERO, waiting_since: None }
    }

    /// How long it has gone on, not counting waits for a person.
    fn busy_for(&self) -> Duration {
        let now_waiting = self.waiting_since.map_or(Duration::ZERO, |s| s.elapsed());
        self.started.elapsed().saturating_sub(self.waited + now_waiting)
    }
}

struct Instance {
    name: String,
    tpl: Template,
    log: Log,
    generation: u64,
    alive: Arc<AtomicBool>,
    nodes: HashMap<String, Node>,
    /// Where each output goes.
    wires: HashMap<PortRef, Vec<PortRef>>,
    /// Which output feeds each input.
    feeds: HashMap<PortRef, PortRef>,
    /// Each node's ports, as checked.
    ports: HashMap<String, graph::Ports>,
    /// The event inputs each node waits for, wired ones only.
    joins: HashMap<String, Vec<String>>,
    /// Behaviors' values, by the output that gives them.
    behaviors: HashMap<PortRef, V>,
    runs: BTreeMap<i64, Run>,
    busy: HashMap<String, Vec<Task>>,
    waiting: HashMap<String, VecDeque<Task>>,
    /// A debounce's latest: its generation, run and value.
    debounce: HashMap<String, (u64, i64, V)>,
    /// What the apps said they take and give, when it was enabled.
    catalog: Schemas,
    /// What it needs, and what it was granted.
    needs: Vec<Need>,
    grant: Option<Grant>,
    /// Runs left by a runtime that stopped, taken up once it is granted.
    held: Vec<crate::log::RunRow>,
    /// The tools wired into each agent, and the memories.
    tools: HashMap<String, Vec<String>>,
    memories: HashMap<String, Vec<String>>,
    /// Each memory's blocks: (memory, block) to its text.
    memory: BTreeMap<(String, String), V>,
    budget: Budget,
}

impl Instance {
    /// Whether it waits for the person to grant what it needs.
    fn ungranted(&self) -> bool {
        !self.grant.as_ref().is_some_and(|g| g.covers(&self.needs))
    }
}

enum Job {
    Tick { instance: String, generation: u64, node: String },
    Delay { instance: String, run: i64, node: String, n: u32, value: V },
    Debounce { instance: String, node: String, generation: u64 },
}

pub struct Engine {
    cfg: Config,
    tx: Sender<Input>,
    rx: Receiver<Input>,
    instances: BTreeMap<String, Instance>,
    timers: BinaryHeap<Reverse<(Instant, u64)>>,
    jobs: HashMap<u64, Job>,
    next_id: u64,
    /// Deliveries waiting: instance, run, input, value.
    queue: VecDeque<(String, i64, PortRef, V)>,
    /// Behaviors' new values, taken up once what is being delivered now
    /// has been: everything that one occurrence reaches reads the values
    /// from before it, as in FRP.
    commits: Vec<(String, PortRef, V)>,
    /// Questions waiting for a person, by id.
    pending: BTreeMap<String, Pending>,
    /// Yeses used: instance, approval and the node they let run, so that
    /// one yes lets each node go once.
    used: std::collections::HashSet<(String, String, String)>,
}

/// A run may fire its nodes this many times; more is taken to be a loop.
const MOST_FIRINGS: u32 = 10_000;

impl Engine {
    pub fn new(cfg: Config) -> Self {
        let (tx, rx) = channel();
        Self { cfg, tx, rx, instances: BTreeMap::new(), timers: BinaryHeap::new(), jobs: HashMap::new(), next_id: 1, queue: VecDeque::new(), commits: vec![], pending: BTreeMap::new(), used: std::collections::HashSet::new() }
    }

    /// What threads send to the runtime with.
    pub fn sender(&self) -> Sender<Input> {
        self.tx.clone()
    }

    /// Starts every flow that was enabled, resuming its runs.
    pub fn start_enabled(&mut self) {
        let Ok(dir) = std::fs::read_dir(&self.cfg.data) else { return };
        let mut names: Vec<String> = dir.flatten().filter(|e| e.path().join("enabled").exists()).filter_map(|e| e.file_name().to_str().map(str::to_owned)).collect();
        names.sort();
        for name in names {
            let params = std::fs::read_to_string(self.cfg.data.join(&name).join("enabled")).ok().and_then(|s| serde_json::from_str::<Map<String, Value>>(&s).ok()).unwrap_or_default();
            if let Err(e) = self.enable(&name, &params) {
                (self.cfg.emit)("problem", json!({ "flow": name, "error": e }));
                eprintln!("neo-flow: {name} could not start again: {e}");
            }
        }
    }

    /// Runs until asked to quit.
    pub fn run(mut self) {
        loop {
            let wait = self.timers.peek().map_or(Duration::from_millis(500), |Reverse((at, _))| at.saturating_duration_since(Instant::now()).min(Duration::from_millis(500)));
            match self.rx.recv_timeout(wait) {
                Ok(Input::Quit) => return,
                Ok(input) => self.handle(input),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
            self.fire_timers();
            self.check_limits();
        }
    }

    /// Handles what has come, and what is due, without waiting: for tests.
    pub fn step(&mut self) -> bool {
        let mut any = false;
        while let Ok(input) = self.rx.try_recv() {
            any = true;
            if matches!(input, Input::Quit) {
                return any;
            }
            self.handle(input);
        }
        self.fire_timers();
        self.check_limits();
        any
    }

    fn handle(&mut self, input: Input) {
        match input {
            Input::Fire { instance, generation, node, value } => {
                if self.instances.get(&instance).is_some_and(|i| i.generation == generation) {
                    let _ = self.start_run(&instance, &node, value);
                }
            }
            Input::Setting { instance, generation, node, value } => {
                if let Some(i) = self.instances.get_mut(&instance).filter(|i| i.generation == generation) {
                    i.behaviors.insert(PortRef { node, port: "value".into() }, value);
                }
            }
            Input::Started { instance, run, node, n, pid, argv } => {
                if let Some(i) = self.instances.get(&instance) {
                    let _ = i.log.task_process(run, &node, n, pid, &json!(argv));
                }
            }
            Input::Done { instance, run, node, n, outputs } => self.done(&instance, run, &node, n, outputs),
            Input::Ask(req, answer) => answer(self.ask(req)),
            Input::ToolCall { instance, run, agent, tool, args, trust, reply } => self.tool_call(&instance, run, &agent, &tool, args, trust, reply),
            Input::Usage { instance, run, node, n, tokens, dollars, turns } => self.usage(&instance, run, &node, n, tokens, dollars, turns),
            Input::StopRun { instance, run, why } => self.stop_run(&instance, run, &why),
            Input::Quit => {}
        }
    }

    fn ask(&mut self, req: Request) -> Result<Value, String> {
        match req {
            Request::List => Ok(json!(self.list())),
            Request::Enable { name, params } => {
                self.enable(&name, &params)?;
                let dir = self.cfg.data.join(&name);
                std::fs::create_dir_all(&dir)
                    .and_then(|()| std::fs::write(dir.join("enabled"), Value::Object(params).to_string()))
                    .map_err(|e| format!("could not note that {name} is enabled: {e}"))?;
                self.status(&name)
            }
            Request::Disable { name } => {
                if !self.turn_off(&name, "the flow was turned off") {
                    return Err(format!("{name} is not enabled"));
                }
                let _ = std::fs::remove_file(self.cfg.data.join(&name).join("enabled"));
                Ok(json!({ "flow": name, "enabled": false }))
            }
            Request::Start { name, input } => {
                let inst = self.instances.get(&name).ok_or_else(|| format!("{name} is not enabled; `neo flow enable {name}` turns it on"))?;
                if inst.ungranted() {
                    return Err(format!("{name} waits for you to grant what it needs: `neo flow needs {name}` lists it, and `neo flow grant {name}` grants it"));
                }
                let manual: Vec<String> = inst.tpl.nodes.iter().filter(|n| n.kind == Kind::Manual).map(|n| n.id.clone()).collect();
                if manual.is_empty() {
                    return Err(format!("{name} has no manual node, so it starts only when its events or timers say"));
                }
                let mut runs = vec![];
                for node in manual {
                    // What the person gave, so as trusted as they are.
                    runs.push(self.start_run(&name, &node, V::trusted(input.clone()))?);
                }
                Ok(json!({ "flow": name, "runs": runs }))
            }
            Request::Stop { name } => {
                let ids: Vec<i64> = self.instances.get(&name).ok_or_else(|| format!("{name} is not enabled"))?.runs.keys().copied().collect();
                for id in &ids {
                    self.stop_run(&name, *id, "it was stopped");
                }
                Ok(json!({ "flow": name, "stopped": ids }))
            }
            Request::StopAll => {
                let mut stopped = 0;
                let names: Vec<String> = self.instances.keys().cloned().collect();
                for name in names {
                    let ids: Vec<i64> = self.instances[&name].runs.keys().copied().collect();
                    for id in ids {
                        self.stop_run(&name, id, "every flow was stopped");
                        stopped += 1;
                    }
                }
                Ok(json!({ "stopped": stopped }))
            }
            Request::Status { name } => self.status(&name),
            Request::Approvals => Ok(Value::Array(self.pending.values().map(|p| self.approval_json(p, false)).collect())),
            Request::ApprovalsWithKeys => Ok(Value::Array(self.pending.values().map(|p| self.approval_json(p, true)).collect())),
            Request::Answer { id, answer, fields, by, key } => self.answer(&id, &answer, fields, by, key),
            Request::Needs { name } => {
                let inst = self.instances.get(&name).ok_or_else(|| format!("{name} is not enabled"))?;
                Ok(grants::needs_json(&name, &inst.needs, inst.grant.as_ref()))
            }
            Request::Grant { name, keys, by } => self.grant(&name, keys, by),
            Request::Runs => Ok(Value::Array(
                self.instances
                    .values()
                    .flat_map(|i| {
                        i.runs.iter().map(|(id, r)| {
                            let asking = self.pending.values().any(|p| p.instance == i.name && p.row.run == *id);
                            json!({ "flow": i.name, "title": i.tpl.title, "run": id, "seconds": r.started.elapsed().as_secs_f64(), "waiting_for_you": asking })
                        })
                    })
                    .collect(),
            )),
            Request::Palette => Ok(Value::Array(crate::palette::kinds().iter().map(crate::palette::KindInfo::to_json).collect())),
            Request::Log { name, run } => {
                let inst = self.instances.get(&name);
                let opened;
                let log = match inst {
                    Some(i) => &i.log,
                    None => {
                        let path = self.cfg.data.join(&name).join("runs.sqlite");
                        if !path.exists() {
                            return Err(format!("{name} has not run"));
                        }
                        opened = Log::open(&path)?;
                        &opened
                    }
                };
                let run = match run {
                    Some(r) => r,
                    None => log.runs(1)?.first().map(|r| r.id).ok_or_else(|| format!("{name} has not run"))?,
                };
                log.detail(run)
            }
            Request::Check { path } => {
                let text = std::fs::read_to_string(&path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
                let schemas = self.cfg.apps.schemas();
                Ok(match graph::read(&text, &Map::new(), &schemas) {
                    Ok(t) => json!({ "ok": true, "title": t.title, "nodes": t.nodes.len(), "problems": [], "warnings": t.warnings.iter().map(graph::Warning::to_json).collect::<Vec<_>>(), "needs": grants::needs(&t, &schemas).iter().map(|n| json!({ "key": n.key, "what": n.what })).collect::<Vec<_>>() }),
                    Err(p) => json!({ "ok": false, "problems": p }),
                })
            }
        }
    }

    fn list(&self) -> Vec<Value> {
        let mut names: Vec<String> = std::fs::read_dir(&self.cfg.flows).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.strip_suffix(".flow.toml").map(str::to_owned)).collect();
        names.extend(self.instances.keys().cloned());
        names.sort();
        names.dedup();
        names
            .into_iter()
            .map(|n| match self.instances.get(&n) {
                Some(i) => json!({ "name": n, "title": i.tpl.title, "enabled": true, "running": i.runs.len() }),
                None => json!({ "name": n, "title": Value::Null, "enabled": false, "running": 0 }),
            })
            .collect()
    }

    fn status(&self, name: &str) -> Result<Value, String> {
        let inst = self.instances.get(name).ok_or_else(|| format!("{name} is not enabled"))?;
        let runs: Vec<Value> = inst.log.runs(10)?.iter().map(|r| r.to_json()).collect();
        let busy: Vec<Value> = inst.busy.iter().flat_map(|(node, ts)| ts.iter().map(move |t| json!({ "node": node, "run": t.run, "attempt": t.attempt }))).collect();
        let waiting: usize = inst.waiting.values().map(VecDeque::len).sum();
        let approvals = self.pending.values().filter(|p| p.instance == name).count();
        Ok(json!({ "flow": name, "title": inst.tpl.title, "enabled": true, "going": inst.runs.keys().collect::<Vec<_>>(), "tasks": busy, "waiting": waiting, "runs": runs, "needs_grant": inst.ungranted(), "approvals": approvals, "warnings": inst.tpl.warnings.iter().map(graph::Warning::to_json).collect::<Vec<_>>() }))
    }

    /// Stops everything an instance is doing and takes it out: its
    /// questions, its tasks (programs with what they started, agents with
    /// theirs) and its runs, which end as stopped. Says whether it was on.
    fn turn_off(&mut self, name: &str, why: &str) -> bool {
        let ids: Vec<i64> = self.instances.get(name).map(|i| i.runs.keys().copied().collect()).unwrap_or_default();
        for id in ids {
            self.drop_questions(name, id);
        }
        let Some(mut inst) = self.instances.remove(name) else { return false };
        inst.alive.store(false, Ordering::SeqCst);
        for runs in inst.busy.values() {
            for t in runs {
                t.cancel.store(true, Ordering::SeqCst);
            }
        }
        for (node, runs) in &inst.busy {
            for t in runs {
                let _ = inst.log.task_ended(t.run, node, t.n, "cancelled", None);
            }
        }
        for (id, _) in std::mem::take(&mut inst.runs) {
            let _ = inst.log.end_run(id, "stopped", Some(why));
            (self.cfg.emit)("run-ended", json!({ "flow": name, "run": id, "state": "stopped", "reason": why }));
        }
        self.used.retain(|(i, _, _)| i != name);
        true
    }

    /// Reads the flow's template, starts watching what starts it, and
    /// resumes its runs.
    fn enable(&mut self, name: &str, params: &Map<String, Value>) -> Result<(), String> {
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') || name.is_empty() {
            return Err(format!("“{name}” is not a flow's name: its file is <name>.flow.toml"));
        }
        let path = self.cfg.flows.join(format!("{name}.flow.toml"));
        let text = std::fs::read_to_string(&path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let schemas = self.cfg.apps.schemas();
        let tpl = graph::read(&text, params, &schemas).map_err(|p| format!("{} has mistakes:\n{}", path.display(), p.join("\n")))?;
        // On again, as after an edit: what it was doing stops first, so
        // that nothing it started is left where no stop can reach it.
        self.turn_off(name, "the flow was turned on again");
        let log = Log::open(&self.cfg.data.join(name).join("runs.sqlite"))?;
        let needs = grants::needs(&tpl, &schemas);
        let grant = Grant::load(&self.cfg.data.join(name));
        let budget = Budget::of(&tpl);
        self.next_id += 1;
        let generation = self.next_id;
        let mut inst = Instance {
            name: name.to_owned(),
            nodes: tpl.nodes.iter().map(|n| (n.id.clone(), n.clone())).collect(),
            ports: tpl.nodes.iter().map(|n| (n.id.clone(), graph::ports(n, &schemas))).collect(),
            wires: HashMap::new(),
            feeds: HashMap::new(),
            joins: HashMap::new(),
            behaviors: HashMap::new(),
            tpl,
            log,
            generation,
            alive: Arc::new(AtomicBool::new(true)),
            runs: BTreeMap::new(),
            busy: HashMap::new(),
            waiting: HashMap::new(),
            debounce: HashMap::new(),
            catalog: schemas.clone(),
            needs,
            grant,
            held: vec![],
            tools: HashMap::new(),
            memories: HashMap::new(),
            memory: BTreeMap::new(),
            budget,
        };
        for w in &inst.tpl.wires {
            for to in &w.to {
                match (w.from.port.as_str(), to.port.as_str()) {
                    // A node into an agent's slot: not a value on a wire.
                    ("tool", "tools") => inst.tools.entry(to.node.clone()).or_default().push(w.from.node.clone()),
                    ("memory", "memory") => inst.memories.entry(to.node.clone()).or_default().push(w.from.node.clone()),
                    _ => {
                        inst.wires.entry(w.from.clone()).or_default().push(to.clone());
                        inst.feeds.insert(to.clone(), w.from.clone());
                    }
                }
            }
        }
        // Memories' blocks: as they were left, or as the template starts them.
        let kept = inst.log.load_state()?;
        for n in inst.tpl.nodes.iter().filter(|n| n.kind == Kind::Memory) {
            for (block, text) in n.settings.get("blocks").and_then(Value::as_object).into_iter().flatten() {
                inst.memory.insert((n.id.clone(), block.clone()), V::trusted(text.clone()));
            }
        }
        for (node, port, v) in &kept {
            if let Some(block) = port.strip_prefix("block:")
                && inst.nodes.get(node).is_some_and(|n| n.kind == Kind::Memory)
            {
                inst.memory.insert((node.clone(), block.to_owned()), v.clone());
            }
        }
        for (to, from) in &inst.feeds {
            let flow = inst.ports.get(&from.node).and_then(|p| p.output(&from.port)).map(|p| p.flow);
            if flow == Some(Flow::Event) {
                inst.joins.entry(to.node.clone()).or_default().push(to.port.clone());
            }
        }
        // A fold or hold starts at its init until it has a value of its own.
        for n in &inst.tpl.nodes {
            let init = match (n.kind, n.text("op").unwrap_or("count")) {
                (Kind::Fold, "count") => json!(0),
                (Kind::Fold, "sum") => json!(0.0),
                (Kind::Fold, "collect") => json!([]),
                (Kind::Fold | Kind::Hold, _) => Value::Null,
                _ => continue,
            };
            let init = n.settings.get("init").cloned().unwrap_or(init);
            inst.behaviors.insert(PortRef { node: n.id.clone(), port: "value".into() }, V::trusted(init));
        }
        for (node, port, v) in kept.into_iter().filter(|(_, p, _)| !p.starts_with("block:")) {
            inst.behaviors.insert(PortRef { node, port }, v);
        }
        let resume = inst.log.running()?;
        if inst.ungranted() {
            // Nothing runs, and nothing starts it, until it is granted.
            inst.held = resume;
            (self.cfg.emit)("grant-needed", json!({ "flow": name }));
            self.instances.insert(name.to_owned(), inst);
            return Ok(());
        }
        self.start_sources(&inst);
        self.instances.insert(name.to_owned(), inst);
        for r in resume {
            self.resume(name, r.id, &r.trigger, r.input);
        }
        Ok(())
    }

    /// Grants a flow what it needs, and starts it if it was waiting.
    fn grant(&mut self, name: &str, keys: Option<Vec<String>>, by: Option<String>) -> Result<Value, String> {
        let inst = self.instances.get_mut(name).ok_or_else(|| format!("{name} is not enabled"))?;
        let was_waiting = inst.ungranted();
        let g = grants::grant(&inst.needs, keys.as_deref(), &by.unwrap_or_else(|| grants::someone("the socket")))?;
        g.save(&self.cfg.data.join(name))?;
        inst.grant = Some(g);
        let answer = grants::needs_json(name, &inst.needs, inst.grant.as_ref());
        if was_waiting {
            let held = std::mem::take(&mut inst.held);
            let Some(inst) = self.instances.remove(name) else { return Ok(answer) };
            self.start_sources(&inst);
            self.instances.insert(name.to_owned(), inst);
            for r in held {
                self.resume(name, r.id, &r.trigger, r.input);
            }
        }
        Ok(answer)
    }

    fn start_sources(&mut self, inst: &Instance) {
        let granted = |key: String| inst.grant.as_ref().is_some_and(|g| g.has(&key));
        for n in &inst.tpl.nodes {
            // An app's event or setting is heard only if it was granted.
            let key = match n.kind {
                Kind::Event => Some(format!("event:{}", n.text("event").unwrap_or_default())),
                Kind::Setting => Some(format!("setting:{}.{}", n.text("app").unwrap_or_default(), n.text("setting").unwrap_or_default())),
                _ => None,
            };
            if let Some(key) = key
                && !granted(key.clone())
            {
                (self.cfg.emit)("problem", json!({ "flow": inst.name, "error": format!("{} was not granted {key}, so {} does not listen", inst.name, n.id) }));
                continue;
            }
            match n.kind {
                Kind::Timer => {
                    let due = next_tick(n);
                    self.schedule(due, Job::Tick { instance: inst.name.clone(), generation: inst.generation, node: n.id.clone() });
                }
                Kind::Event => {
                    let event = n.text("event").unwrap_or_default().to_owned();
                    let app = event.split('.').next().unwrap_or_default().to_owned();
                    let (apps, tx, alive, instance, generation, node) = (self.cfg.apps.clone(), Mutex::new(self.tx.clone()), inst.alive.clone(), inst.name.clone(), inst.generation, n.id.clone());
                    let _ = std::thread::Builder::new().name(format!("flow-{instance}-{node}")).spawn(move || {
                        while alive.load(Ordering::SeqCst) {
                            let _ = apps.watch(&app, &mut |e| {
                                if !alive.load(Ordering::SeqCst) {
                                    return false;
                                }
                                if e.get("event").and_then(Value::as_str) == Some(event.as_str()) {
                                    let value = V::untrusted(e.get("fields").cloned().unwrap_or(Value::Null), event.clone());
                                    let _ = tx.lock().map(|tx| drop(tx.send(Input::Fire { instance: instance.clone(), generation, node: node.clone(), value })));
                                }
                                true
                            });
                            // The app is not running, or has gone: look again soon.
                            std::thread::sleep(Duration::from_millis(500));
                        }
                    });
                }
                Kind::Setting => {
                    let (app, setting) = (n.text("app").unwrap_or_default().trim_start_matches("neo-").to_owned(), n.text("setting").unwrap_or_default().to_owned());
                    let every = n.seconds("every").unwrap_or(Duration::from_secs(2)).max(Duration::from_millis(100));
                    let (apps, tx, alive, instance, generation, node) = (self.cfg.apps.clone(), Mutex::new(self.tx.clone()), inst.alive.clone(), inst.name.clone(), inst.generation, n.id.clone());
                    let _ = std::thread::Builder::new().name(format!("flow-{instance}-{node}")).spawn(move || {
                        let mut last = None;
                        while alive.load(Ordering::SeqCst) {
                            if let Ok(v) = apps.get(&app, &setting)
                                && last.as_ref() != Some(&v)
                            {
                                last = Some(v.clone());
                                let value = V::untrusted(v, format!("{app} setting {setting}"));
                                let _ = tx.lock().map(|tx| drop(tx.send(Input::Setting { instance: instance.clone(), generation, node: node.clone(), value })));
                            }
                            std::thread::sleep(every);
                        }
                    });
                }
                _ => {}
            }
        }
    }

    fn schedule(&mut self, at: Instant, job: Job) {
        self.next_id += 1;
        self.jobs.insert(self.next_id, job);
        self.timers.push(Reverse((at, self.next_id)));
    }

    fn fire_timers(&mut self) {
        let now = Instant::now();
        while let Some(Reverse((at, id))) = self.timers.peek().copied() {
            if at > now {
                break;
            }
            self.timers.pop();
            let Some(job) = self.jobs.remove(&id) else { continue };
            match job {
                Job::Tick { instance, generation, node } => {
                    let Some(n) = self.instances.get(&instance).filter(|i| i.generation == generation).and_then(|i| i.nodes.get(&node)).cloned() else { continue };
                    let _ = self.start_run(&instance, &node, V::trusted(json!(chrono::Local::now().to_rfc3339())));
                    self.schedule(next_tick(&n), Job::Tick { instance, generation, node });
                }
                Job::Delay { instance, run, node, n, value } => {
                    let Some(inst) = self.instances.get_mut(&instance) else { continue };
                    let Some(r) = inst.runs.get_mut(&run) else { continue };
                    r.outstanding = r.outstanding.saturating_sub(1);
                    let out = Outputs::from([("out".to_owned(), value)]);
                    let _ = inst.log.save_firing(run, &node, n, &out);
                    self.emit_outputs(&instance, run, &node, &out);
                    self.settle(&instance, run);
                }
                Job::Debounce { instance, node, generation } => {
                    let Some(inst) = self.instances.get_mut(&instance) else { continue };
                    let Some((g, run, value)) = inst.debounce.get(&node).cloned() else { continue };
                    if g != generation {
                        continue;
                    }
                    inst.debounce.remove(&node);
                    let Some(r) = inst.runs.get_mut(&run) else { continue };
                    r.outstanding = r.outstanding.saturating_sub(1);
                    let n = next_n(r, &node);
                    let out = Outputs::from([("out".to_owned(), value)]);
                    let _ = inst.log.save_firing(run, &node, n, &out);
                    self.emit_outputs(&instance, run, &node, &out);
                    self.settle(&instance, run);
                }
            }
        }
    }

    fn check_limits(&mut self) {
        let mut over = vec![];
        for (name, inst) in &self.instances {
            for (id, r) in &inst.runs {
                if r.waiting_since.is_none() && r.busy_for() > inst.tpl.limits.run {
                    over.push((name.clone(), *id, inst.tpl.limits.run));
                }
            }
        }
        for (name, id, limit) in over {
            self.stop_run(&name, id, &format!("it went on longer than {} seconds", limit.as_secs_f32()));
        }
        self.time_out();
    }

    /// What an agent used, as it goes: kept for the flow's budget, and the
    /// run stopped as soon as its budget, or the day's, is used up, though
    /// several agents spend from it at once.
    #[allow(clippy::too_many_arguments)]
    fn usage(&mut self, instance: &str, run: i64, node: &str, n: u32, tokens: u64, dollars: f64, turns: u64) {
        let Some(i) = self.instances.get(instance) else { return };
        let _ = i.log.add_usage(run, node, n, tokens, dollars, turns);
        if !i.runs.contains_key(&run) {
            return;
        }
        let b = i.budget;
        let (run_tokens, run_dollars, run_turns) = i.log.run_usage(run).unwrap_or((0, 0.0, 0));
        let (day_tokens, day_dollars) = i.log.day_usage().unwrap_or((0, 0.0));
        let over = if day_tokens > b.tokens_per_day || day_dollars > b.dollars_per_day {
            Some("the flow's budget for today is used up".to_owned())
        } else if run_turns > b.turns_per_run || run_tokens > b.tokens_per_run || run_dollars > b.dollars_per_run {
            Some("the run's budget is used up".to_owned())
        } else {
            None
        };
        if let Some(why) = over {
            self.stop_run(instance, run, &format!("{node}: {why}"));
        }
    }

    fn start_run(&mut self, instance: &str, node: &str, value: V) -> Result<i64, String> {
        let inst = self.instances.get_mut(instance).ok_or_else(|| format!("{instance} is not enabled"))?;
        let id = inst.log.start_run(node, &value)?;
        inst.runs.insert(id, Run::new());
        (self.cfg.emit)("run-started", json!({ "flow": instance, "run": id, "trigger": node }));
        self.fire(instance, id, node, Inputs::from([("in".to_owned(), value)]));
        self.settle(instance, id);
        Ok(id)
    }

    fn resume(&mut self, instance: &str, id: i64, trigger: &str, input: V) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        if !inst.nodes.contains_key(trigger) {
            let _ = inst.log.end_run(id, "failed", Some("the node that started it is no longer in the flow"));
            return;
        }
        inst.runs.insert(id, Run::new());
        (self.cfg.emit)("run-resumed", json!({ "flow": instance, "run": id }));
        self.fire(instance, id, trigger, Inputs::from([("in".to_owned(), input)]));
        self.settle(instance, id);
    }

    /// A node fires in a run with what reached it.
    fn fire(&mut self, instance: &str, run: i64, node_id: &str, inputs: Inputs) {
        let (node, n, logged) = {
            let Some(inst) = self.instances.get_mut(instance) else { return };
            let Some(node) = inst.nodes.get(node_id).cloned() else { return };
            let Some(r) = inst.runs.get_mut(&run) else { return };
            let n = next_n(r, node_id);
            let total: u32 = r.fired.values().sum();
            if total > MOST_FIRINGS {
                let why = format!("its nodes fired more than {MOST_FIRINGS} times: the flow may go round in a loop");
                self.stop_run(instance, run, &why);
                return;
            }
            // Done before, in a run played again: taken from the log.
            let logged = if node.kind.effectful() { None } else { inst.log.firing(run, node_id, n).ok().flatten() };
            (node, n, logged)
        };
        if let Some(out) = logged {
            self.emit_outputs(instance, run, node_id, &out);
            return;
        }
        let value = || inputs.get("in").cloned().unwrap_or_else(|| V::trusted(Value::Null));
        match node.kind {
            Kind::Event | Kind::Timer | Kind::Manual => {
                let out = nodes::source(&node, &value());
                self.log_firing(instance, run, node_id, n, &out);
                self.emit_outputs(instance, run, node_id, &out);
            }
            Kind::Delay => {
                self.add_outstanding(instance, run);
                let at = Instant::now() + node.seconds("seconds").unwrap_or_default();
                self.schedule(at, Job::Delay { instance: instance.to_owned(), run, node: node_id.to_owned(), n, value: value() });
            }
            Kind::Debounce => {
                self.next_id += 1;
                let g = self.next_id;
                let before = {
                    let Some(inst) = self.instances.get_mut(instance) else { return };
                    let Some(r) = inst.runs.get_mut(&run) else { return };
                    // This firing gives nothing itself; the debounce does,
                    // later, under this number.
                    r.fired.insert(node_id.to_owned(), n);
                    r.outstanding += 1;
                    inst.debounce.insert(node_id.to_owned(), (g, run, value())).map(|(_, before, _)| before)
                };
                if let Some(before) = before {
                    if let Some(b) = self.instances.get_mut(instance).and_then(|i| i.runs.get_mut(&before)) {
                        b.outstanding = b.outstanding.saturating_sub(1);
                    }
                    if before != run {
                        self.settle(instance, before);
                    }
                }
                let at = Instant::now() + node.seconds("seconds").unwrap_or_default();
                self.schedule(at, Job::Debounce { instance: instance.to_owned(), node: node_id.to_owned(), generation: g });
            }
            Kind::Command | Kind::Program | Kind::Agent | Kind::Approval => self.effect(instance, run, &node, n, inputs),
            // A memory is not fired: agents read and change it.
            Kind::Memory => {}
            _ => {
                let Some(inst) = self.instances.get_mut(instance) else { return };
                let key = PortRef { node: node_id.to_owned(), port: "value".into() };
                // Its own newest value, even if not taken up by readers yet.
                let own = self.commits.iter().rev().find(|(i, k, _)| i == instance && *k == key).map(|(_, _, v)| v.clone()).or_else(|| inst.behaviors.get(&key).cloned());
                let (out, state) = nodes::pure(&node, &inputs, own.as_ref());
                if let Some(state) = state {
                    let _ = inst.log.save_state(node_id, "value", &state);
                    self.commits.push((instance.to_owned(), key, state));
                }
                let _ = inst.log.save_firing(run, node_id, n, &out);
                self.emit_outputs(instance, run, node_id, &out);
            }
        }
    }

    fn log_firing(&self, instance: &str, run: i64, node: &str, n: u32, out: &Outputs) {
        if let Some(inst) = self.instances.get(instance) {
            let _ = inst.log.save_firing(run, node, n, out);
        }
    }

    fn add_outstanding(&mut self, instance: &str, run: i64) {
        if let Some(r) = self.instances.get_mut(instance).and_then(|i| i.runs.get_mut(&run)) {
            r.outstanding += 1;
        }
    }

    /// A command or program fires: taken from the log if it ended before,
    /// else run, as its concurrency says.
    fn effect(&mut self, instance: &str, run: i64, node: &Node, n: u32, inputs: Inputs) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let mut attempt = 1;
        let mut restarted = false;
        match inst.log.task(run, &node.id, n) {
            Ok(Some(t)) if t.state == "done" || t.state == "failed" => {
                let out = t.result.unwrap_or_default();
                self.emit_outputs(instance, run, &node.id, &out);
                return;
            }
            Ok(Some(t)) if t.state == "dropped" || t.state == "cancelled" => return,
            // A question put before the runtime stopped: put again, as it was.
            Ok(Some(t)) if node.kind == Kind::Approval => attempt = t.attempt,
            Ok(Some(t)) => {
                // Started by a runtime that stopped before it ended.
                if let (Some(pid), Some(argv)) = (t.pid, &t.argv) {
                    nodes::stop_orphan(pid, argv);
                }
                if node.on_restart == OnRestart::Fail {
                    let out = Outputs::from([("error".to_owned(), V::trusted(json!("the runtime stopped while it ran, and its node says not to run it again")))]);
                    let _ = inst.log.task_ended(run, &node.id, n, "failed", Some(&out));
                    self.emit_outputs(instance, run, &node.id, &out);
                    return;
                }
                attempt = t.attempt + 1;
                restarted = graph::effect_of(node, &inst.catalog) == Some(neo_desktop::control::schema::Effect::Outward);
            }
            _ => {}
        }
        let mut task = Task::new(run, n, inputs, attempt);
        task.restarted = restarted;
        let busy = inst.busy.get(&node.id).map_or(0, Vec::len);
        let room = match node.concurrency {
            // Questions don't wait for each other.
            _ if node.kind == Kind::Approval => usize::MAX,
            Concurrency::Parallel(k) => k,
            _ => 1,
        };
        let Some(r) = inst.runs.get_mut(&run) else { return };
        if busy < room {
            r.outstanding += 1;
            self.start_task(instance, node, task);
            return;
        }
        match node.concurrency {
            Concurrency::Queue | Concurrency::Parallel(_) => {
                r.outstanding += 1;
                inst.waiting.entry(node.id.clone()).or_default().push_back(task);
                (self.cfg.emit)("node-state", json!({ "flow": instance, "run": run, "node": node.id, "state": "waiting" }));
            }
            Concurrency::Drop => {
                let _ = inst.log.task_started(run, &node.id, n, attempt, &inputs_json(&task.inputs));
                let _ = inst.log.task_ended(run, &node.id, n, "dropped", None);
            }
            Concurrency::Latest => {
                r.outstanding += 1;
                let old = inst.busy.remove(&node.id).unwrap_or_default();
                // A task put aside takes its question with it.
                let asked: Vec<String> = old.iter().filter(|t| t.asking).flat_map(|t| self.pending.iter().filter(|(_, p)| p.instance == instance && p.row.run == t.run && matches!(&p.purpose, safety::Purpose::Call { node: id, n } | safety::Purpose::Guard { tool: id, n, .. } if *id == node.id && *n == t.n)).map(|(id, _)| id.clone())).collect();
                for t in &old {
                    t.cancel.store(true, Ordering::SeqCst);
                    let _ = inst.log.task_ended(t.run, &node.id, t.n, "cancelled", None);
                    if let Some(r) = inst.runs.get_mut(&t.run) {
                        r.outstanding = r.outstanding.saturating_sub(1);
                    }
                }
                for id in asked {
                    self.drop_question(&id);
                }
                self.start_task(instance, node, task);
                for t in old {
                    self.settle(instance, t.run);
                }
            }
        }
    }

    fn start_task(&mut self, instance: &str, node: &Node, task: Task) {
        if node.kind == Kind::Approval {
            self.ask_node(instance, node, task);
            return;
        }
        let Some(inst) = self.instances.get(instance) else { return };
        let verdict = self.verdict(inst, node, &task);
        match verdict {
            safety::Verdict::Run(uses) => {
                for a in uses {
                    self.used.insert((instance.to_owned(), a, node.id.clone()));
                }
            }
            safety::Verdict::Refuse(why) => return self.refuse(instance, node, task, why),
            safety::Verdict::Ask { action, from } => return self.ask_call(instance, node, task, action, from),
        }
        if node.kind == Kind::Agent {
            return self.start_agent(instance, node, task);
        }
        let Some(inst) = self.instances.get(instance) else { return };
        // A program's secret, in its environment only.
        let mut env = vec![];
        if node.kind == Kind::Program
            && let Some(name) = grants::secret_of(node)
        {
            match self.cfg.secrets.get(&name) {
                Ok(Some(v)) => {
                    inst.log.hide(&v);
                    env.push((node.text("secret-env").unwrap_or("FLOW_SECRET").to_owned(), v));
                }
                Ok(None) => return self.refuse(instance, node, task, format!("there is no key “{name}” in the keychain: `neo-flow secret set {name}` keeps one")),
                Err(e) => return self.refuse(instance, node, task, e),
            }
        }
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let _ = inst.log.task_started(task.run, &node.id, task.n, task.attempt, &inputs_json(&task.inputs));
        inst.busy.entry(node.id.clone()).or_default().push(task.clone());
        (self.cfg.emit)("node-state", json!({ "flow": instance, "run": task.run, "node": node.id, "state": "running" }));
        let (apps, tx, node, instance) = (self.cfg.apps.clone(), self.tx.clone(), node.clone(), instance.to_owned());
        let _ = std::thread::Builder::new().name(format!("flow-task-{}", node.id)).spawn(move || {
            let outputs = match node.kind {
                Kind::Command => nodes::run_command(apps.as_ref(), &node, &task.inputs),
                _ => {
                    let (tx2, instance2, id) = (tx.clone(), instance.clone(), node.id.clone());
                    nodes::run_program(&node, &task.inputs, &env, &task.cancel, &mut |s| {
                        let _ = tx2.send(Input::Started { instance: instance2.clone(), run: task.run, node: id.clone(), n: task.n, pid: s.pid, argv: s.argv });
                    })
                }
            };
            if !task.cancel.load(Ordering::SeqCst) {
                let _ = tx.send(Input::Done { instance, run: task.run, node: node.id.clone(), n: task.n, outputs });
            }
        });
    }

    fn done(&mut self, instance: &str, run: i64, node_id: &str, n: u32, outputs: Outputs) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        // Whatever a task gives, with every secret this flow handed out put
        // out of sight, before it is logged, told or sent on.
        let hidden = inst.log.hidden();
        let outputs: Outputs = if hidden.is_empty() { outputs } else { outputs.into_iter().map(|(k, v)| (k, V { data: crate::secrets::scrub_json(&v.data, &hidden), ..v })).collect() };
        let Some(busy) = inst.busy.get_mut(node_id) else { return };
        let Some(i) = busy.iter().position(|t| t.run == run && t.n == n) else { return };
        let task = busy.remove(i);
        let state = if outputs.contains_key("error") { "failed" } else { "done" };
        let _ = inst.log.task_ended(run, node_id, n, state, Some(&outputs));
        (self.cfg.emit)("node-state", json!({ "flow": instance, "run": run, "node": node_id, "state": state }));
        if let Some(r) = inst.runs.get_mut(&run) {
            r.outstanding = r.outstanding.saturating_sub(1);
        }
        // A call an agent made: its answer goes back to the agent.
        if let Some(reply) = &task.reply {
            let _ = reply.send(agents::tool_result(&outputs, &inst.log.hidden()));
            if let Some(next) = inst.waiting.get_mut(node_id).and_then(VecDeque::pop_front)
                && let Some(node) = inst.nodes.get(node_id).cloned()
            {
                self.start_task(instance, &node, next);
            }
            self.settle(instance, run);
            return;
        }
        // The next waiting its turn.
        if let Some(next) = inst.waiting.get_mut(node_id).and_then(VecDeque::pop_front)
            && let Some(node) = inst.nodes.get(node_id).cloned()
        {
            self.start_task(instance, &node, next);
        }
        if self.instances.get(instance).is_some_and(|i| i.runs.contains_key(&run)) {
            self.emit_outputs(instance, run, node_id, &outputs);
            self.settle(instance, run);
        }
    }

    /// Sends what a node gave along its wires.
    fn emit_outputs(&mut self, instance: &str, run: i64, node_id: &str, out: &Outputs) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let mut heard_error = false;
        for (port, v) in out {
            // For an editor to light the wire: what came out, and how far it can be trusted.
            let hidden = inst.log.hidden();
            let mut told = json!({ "flow": instance, "run": run, "node": node_id, "port": port, "value": summary(&crate::secrets::scrub_json(&v.data, &hidden)), "trusted": v.trust == crate::value::Trust::Trusted });
            if let crate::value::Trust::Untrusted(from) = &v.trust {
                told["from"] = json!(from);
            }
            (self.cfg.emit)("value", told);
            let from = PortRef { node: node_id.to_owned(), port: port.clone() };
            let flow = inst.ports.get(node_id).and_then(|p| p.output(port)).map_or(Flow::Event, |p| p.flow);
            if flow == Flow::Behavior {
                // Kept for whatever reads it; a run played again leaves the
                // newest value as it is.
                if inst.nodes.get(node_id).is_some_and(|n| n.kind == Kind::Setting) {
                    inst.behaviors.insert(from.clone(), v.clone());
                }
                continue;
            }
            let targets = inst.wires.get(&from).cloned().unwrap_or_default();
            if port == "error" && !targets.is_empty() {
                heard_error = true;
            }
            for to in targets {
                self.queue.push_back((instance.to_owned(), run, to, v.clone()));
            }
        }
        // Tasks say how they went when they end; the rest, as they fire.
        if inst.nodes.get(node_id).is_some_and(|n| !n.kind.effectful()) {
            let state = if out.contains_key("error") { "failed" } else { "done" };
            (self.cfg.emit)("node-state", json!({ "flow": instance, "run": run, "node": node_id, "state": state }));
        }
        if let Some(e) = out.get("error")
            && !heard_error
            && let Some(r) = inst.runs.get_mut(&run)
        {
            r.failed.get_or_insert_with(|| format!("{node_id}: {}", e.data.as_str().unwrap_or("failed")));
        }
    }

    /// Delivers what is waiting, then ends the run if nothing is left.
    fn settle(&mut self, instance: &str, run: i64) {
        while let Some((inst_name, r, to, v)) = self.queue.pop_front() {
            self.deliver(&inst_name, r, &to, v);
        }
        for (name, key, v) in std::mem::take(&mut self.commits) {
            if let Some(i) = self.instances.get_mut(&name) {
                i.behaviors.insert(key, v);
            }
        }
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let Some(r) = inst.runs.get(&run) else { return };
        let waiting = inst.waiting.values().flatten().any(|t| t.run == run);
        if r.outstanding == 0 && !waiting {
            let failed = r.failed.clone();
            inst.runs.remove(&run);
            let prefix = format!("{instance}/{run}/");
            self.used.retain(|(_, a, _)| !a.starts_with(&prefix));
            let state = if failed.is_some() { "failed" } else { "done" };
            let _ = inst.log.end_run(run, state, failed.as_deref());
            (self.cfg.emit)("run-ended", json!({ "flow": instance, "run": run, "state": state, "reason": failed }));
        }
    }

    fn deliver(&mut self, instance: &str, run: i64, to: &PortRef, v: V) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let Some(node) = inst.nodes.get(&to.node) else { return };
        let kind = node.kind;
        let Some(r) = inst.runs.get_mut(&run) else { return };
        let mut inputs = if kind == Kind::Merge {
            Inputs::from([(to.port.clone(), v)])
        } else {
            let join = r.joins.entry(to.node.clone()).or_default();
            join.insert(to.port.clone(), v);
            let wanted = inst.joins.get(&to.node).cloned().unwrap_or_default();
            if !wanted.iter().all(|p| join.contains_key(p)) {
                return;
            }
            r.joins.remove(&to.node).unwrap_or_default()
        };
        // Behaviors, read now.
        for (input, from) in &inst.feeds {
            if input.node == to.node
                && let Some(b) = inst.behaviors.get(from)
                && !inst.joins.get(&to.node).is_some_and(|j| j.contains(&input.port))
            {
                inputs.insert(input.port.clone(), b.clone());
            }
        }
        self.fire(instance, run, &to.node.clone(), inputs);
    }

    fn stop_run(&mut self, instance: &str, run: i64, why: &str) {
        if !self.instances.get(instance).is_some_and(|i| i.runs.contains_key(&run)) {
            return;
        }
        self.drop_questions(instance, run);
        let Some(inst) = self.instances.get_mut(instance) else { return };
        if inst.runs.remove(&run).is_none() {
            return;
        }
        for (node, ts) in inst.busy.iter_mut() {
            ts.retain(|t| {
                if t.run == run {
                    t.cancel.store(true, Ordering::SeqCst);
                    let _ = inst.log.task_ended(run, node, t.n, "cancelled", None);
                    false
                } else {
                    true
                }
            });
        }
        for q in inst.waiting.values_mut() {
            q.retain(|t| t.run != run);
        }
        let _ = inst.log.end_run(run, "stopped", Some(why));
        (self.cfg.emit)("run-ended", json!({ "flow": instance, "run": run, "state": "stopped", "reason": why }));
        // Nodes freed by the stop take their next.
        let freed: Vec<(String, Task)> = inst
            .waiting
            .iter_mut()
            .filter_map(|(node, q)| {
                let room = match inst.nodes.get(node).map(|n| n.concurrency) {
                    Some(Concurrency::Parallel(k)) => k,
                    _ => 1,
                };
                (inst.busy.get(node).map_or(0, Vec::len) < room).then(|| q.pop_front().map(|t| (node.clone(), t))).flatten()
            })
            .collect();
        for (node, t) in freed {
            if let Some(n) = self.instances.get(instance).and_then(|i| i.nodes.get(&node)).cloned() {
                self.start_task(instance, &n, t);
            }
        }
    }

    pub fn flows_dir(&self) -> &Path {
        &self.cfg.flows
    }
}

/// Most of a value, as JSON text, for telling: at most 160 characters.
pub fn summary(v: &Value) -> String {
    let text = v.to_string();
    if text.chars().count() <= 160 { text } else { format!("{}…", text.chars().take(159).collect::<String>()) }
}

fn next_n(r: &mut Run, node: &str) -> u32 {
    let n = r.fired.entry(node.to_owned()).or_insert(0);
    let this = *n;
    *n += 1;
    this
}

fn inputs_json(i: &Inputs) -> Value {
    Value::Object(i.iter().map(|(k, v)| (k.clone(), v.to_json())).collect())
}

/// When a timer next ticks.
fn next_tick(n: &Node) -> Instant {
    if let Some(every) = n.seconds("every") {
        return Instant::now() + every.max(Duration::from_millis(100));
    }
    let Some((h, m)) = n.text("at").and_then(graph::parse_at) else { return Instant::now() + Duration::from_secs(3600) };
    use chrono::{Local, Timelike};
    let now = Local::now();
    let mut secs = (h as i64 * 3600 + m as i64 * 60) - now.num_seconds_from_midnight() as i64;
    if secs <= 0 {
        secs += 86_400;
    }
    Instant::now() + Duration::from_secs(secs as u64)
}

/// Starts a runtime on a thread of its own, with every enabled flow.
pub fn spawn(cfg: Config) -> (Sender<Input>, std::thread::JoinHandle<()>) {
    let (ready_tx, ready_rx) = channel();
    let handle = std::thread::Builder::new()
        .name("neo-flow".into())
        .spawn(move || {
            let mut e = Engine::new(cfg);
            let _ = ready_tx.send(e.sender());
            e.start_enabled();
            e.run();
        })
        .expect("a thread");
    (ready_rx.recv().expect("the runtime starts"), handle)
}

/// Asks a runtime something and waits for the answer.
pub fn ask(tx: &Sender<Input>, req: Request) -> Result<Value, String> {
    let (a, b) = channel();
    tx.send(Input::Ask(req, Box::new(move |r| drop(a.send(r))))).map_err(|_| "the runtime has ended".to_owned())?;
    b.recv_timeout(Duration::from_secs(30)).map_err(|_| "the runtime did not answer".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Schemas;

    /// Apps that answer from a table and note every command run.
    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<(String, Map<String, Value>)>>,
        settings: Mutex<HashMap<String, Value>>,
    }

    impl Apps for Fake {
        fn run(&self, command: &str, args: Map<String, Value>) -> Result<Value, String> {
            self.calls.lock().unwrap().push((command.to_owned(), args.clone()));
            match command {
                "calc.double" => Ok(json!(args.get("n").and_then(Value::as_f64).unwrap_or(0.0) * 2.0)),
                "slow.wait" => {
                    std::thread::sleep(Duration::from_millis(args.get("ms").and_then(Value::as_u64).unwrap_or(300)));
                    Ok(json!(true))
                }
                "fail.now" => Err("it could not".into()),
                _ => Ok(json!(true)),
            }
        }

        fn get(&self, _: &str, setting: &str) -> Result<Value, String> {
            self.settings.lock().unwrap().get(setting).cloned().ok_or_else(|| "not set".into())
        }

        fn watch(&self, _: &str, _: &mut dyn FnMut(&Value) -> bool) -> Result<(), String> {
            Err("not running".into())
        }

        fn schemas(&self) -> Schemas {
            let mut s = Schemas::default();
            s.add(
                &json!([
                    { "name": "calc.double", "params": [{ "name": "n", "type": "number", "optional": false }], "result": "number", "effect": "read" },
                    { "name": "slow.wait", "params": [{ "name": "ms", "type": "integer", "optional": true }, { "name": "tag", "type": "any", "optional": true }], "result": null, "effect": "change" },
                    { "name": "fail.now", "params": [], "result": null, "effect": "change" },
                    { "name": "note.two", "params": [{ "name": "a", "type": "any", "optional": false }, { "name": "b", "type": "any", "optional": false }], "result": null, "effect": "change" },
                ]),
                &json!([]),
            );
            s
        }
    }

    struct World {
        dir: tempfile::TempDir,
        apps: Arc<Fake>,
        events: Arc<Mutex<Vec<(String, Value)>>>,
    }

    impl World {
        fn new() -> Self {
            Self { dir: tempfile::tempdir().unwrap(), apps: Arc::new(Fake::default()), events: Arc::default() }
        }

        fn flow(&self, name: &str, toml: &str) {
            std::fs::create_dir_all(self.dir.path().join("flows")).unwrap();
            std::fs::write(self.dir.path().join("flows").join(format!("{name}.flow.toml")), toml).unwrap();
        }

        fn engine(&self) -> Engine {
            let events = self.events.clone();
            let mut cfg = Config::new(self.dir.path().join("flows"), self.dir.path().join("data"), self.apps.clone(), Box::new(move |n, f| events.lock().unwrap().push((n.to_owned(), f))));
            cfg.secrets = Arc::new(crate::secrets::InMemory::default());
            let mut e = Engine::new(cfg);
            e.start_enabled();
            e
        }

        fn ended(&self) -> Vec<Value> {
            self.events.lock().unwrap().iter().filter(|(n, _)| n == "run-ended").map(|(_, f)| f.clone()).collect()
        }

        fn calls(&self) -> Vec<String> {
            self.apps.calls.lock().unwrap().iter().map(|(c, _)| c.clone()).collect()
        }
    }

    /// Asks the engine; a flow enabled is granted all it needs, as a
    /// person would on first running it.
    fn ask(e: &mut Engine, req: Request) -> Result<Value, String> {
        let grant = match &req {
            Request::Enable { name, .. } => Some(name.clone()),
            _ => None,
        };
        let out = e.ask(req)?;
        if let Some(name) = grant {
            e.ask(Request::Grant { name, keys: None, by: Some("a test".into()) })?;
        }
        Ok(out)
    }

    /// Steps the engine until `done` holds, or fails after a while.
    fn until(e: &mut Engine, what: &str, mut done: impl FnMut(&Engine) -> bool) {
        let began = Instant::now();
        while !done(e) {
            assert!(began.elapsed() < Duration::from_secs(10), "waited too long for {what}");
            e.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn going(e: &Engine, name: &str) -> usize {
        e.instances.get(name).map_or(0, |i| i.runs.len())
    }

    #[test]
    fn a_manual_run_goes_through_a_command_and_a_program() {
        let w = World::new();
        let out = w.dir.path().join("out.txt");
        w.flow(
            "double",
            &format!(
                r#"
name = "Double it"
[[node]]
id = "go"
kind = "manual"
[[node]]
id = "n"
kind = "map"
pick = "n"
[[node]]
id = "double"
kind = "command"
command = "calc.double"
[[node]]
id = "write"
kind = "program"
argv = ["sh", "-c", "echo \"$FLOW_VALUE\" > \"$FLOW_TO\""]
env = {{ to = "{}" }}
[[wire]]
from = "go.out"
to = "n.in"
[[wire]]
from = "n.out"
to = "double.n"
[[wire]]
from = "double.result"
to = "write.value"
"#,
                out.display()
            ),
        );
        let mut e = w.engine();
        assert_eq!(ask(&mut e, Request::Enable { name: "double".into(), params: Map::new() }).unwrap()["enabled"], json!(true));
        let started = ask(&mut e, Request::Start { name: "double".into(), input: json!({ "n": 21 }) }).unwrap();
        let run = started["runs"][0].as_i64().unwrap();
        until(&mut e, "the run to end", |e| going(e, "double") == 0);
        assert_eq!(std::fs::read_to_string(&out).unwrap().trim(), "42.0");
        assert_eq!(w.ended()[0]["state"], json!("done"));
        let log = ask(&mut e, Request::Log { name: "double".into(), run: Some(run) }).unwrap();
        assert_eq!(log["tasks"].as_array().unwrap().len(), 2);
        assert_eq!(log["tasks"][0]["inputs"]["n"]["trust"], json!("trusted"), "what the person typed");
        assert_eq!(log["tasks"][1]["inputs"]["value"]["trust"], json!({ "untrusted": "calc.double" }), "what an app said");
        assert!(ask(&mut e, Request::Start { name: "nope".into(), input: json!({}) }).unwrap_err().contains("not enabled"));
    }

    #[test]
    fn outputs_are_told_as_values_and_nodes_as_states() {
        let w = World::new();
        w.flow(
            "tell",
            r#"
[[node]]
id = "go"
kind = "manual"
[[node]]
id = "m"
kind = "map"
template = "seen {n}"
[[node]]
id = "double"
kind = "command"
command = "calc.double"
[[wire]]
from = "go.out"
to = ["m.in"]
[[wire]]
from = "go.out"
to = "double.trigger"
"#,
        );
        let mut e = w.engine();
        ask(&mut e, Request::Enable { name: "tell".into(), params: Map::new() }).unwrap();
        ask(&mut e, Request::Start { name: "tell".into(), input: json!({ "n": 2 }) }).unwrap();
        until(&mut e, "the run to end", |e| going(e, "tell") == 0);
        let events = w.events.lock().unwrap().clone();
        let values: Vec<&Value> = events.iter().filter(|(n, _)| n == "value").map(|(_, f)| f).collect();
        let m = values.iter().find(|v| v["node"] == "m" && v["port"] == "out").expect("m.out is told");
        assert_eq!((m["flow"].clone(), m["value"].clone(), m["trusted"].clone()), (json!("tell"), json!("\"seen 2\""), json!(true)));
        assert!(m["run"].as_i64().is_some());
        let result = values.iter().find(|v| v["node"] == "double" && v["port"] == "result").expect("double.result is told");
        assert_eq!((result["trusted"].clone(), result["from"].clone()), (json!(false), json!("calc.double")));
        let states: Vec<(String, String)> = events.iter().filter(|(n, _)| n == "node-state").map(|(_, f)| (f["node"].as_str().unwrap().to_owned(), f["state"].as_str().unwrap().to_owned())).collect();
        let double: Vec<&str> = states.iter().filter(|(n, _)| n == "double").map(|(_, s)| s.as_str()).collect();
        assert_eq!(double, ["running", "done"]);
        assert!(states.contains(&("m".into(), "done".into())), "{states:?}");
        // A long value is cut short.
        assert!(summary(&json!("x".repeat(500))).chars().count() <= 160);
    }

    #[test]
    fn a_node_waits_for_all_its_event_inputs_in_the_run() {
        let w = World::new();
        w.flow(
            "join",
            r#"
[[node]]
id = "go"
kind = "manual"
[[node]]
id = "slow"
kind = "delay"
seconds = 0.1
[[node]]
id = "note"
kind = "command"
command = "note.two"
[[wire]]
from = "go.out"
to = ["note.a", "slow.in"]
[[wire]]
from = "slow.out"
to = "note.b"
"#,
        );
        let mut e = w.engine();
        ask(&mut e, Request::Enable { name: "join".into(), params: Map::new() }).unwrap();
        ask(&mut e, Request::Start { name: "join".into(), input: json!("x") }).unwrap();
        e.step();
        assert!(w.calls().is_empty(), "b has not come yet");
        until(&mut e, "the run", |e| going(e, "join") == 0);
        assert_eq!(w.calls(), ["note.two"]);
        assert_eq!(w.apps.calls.lock().unwrap()[0].1, Map::from_iter([("a".to_owned(), json!("x")), ("b".to_owned(), json!("x"))]));
    }

    #[test]
    fn a_failure_with_nothing_to_hear_it_fails_the_run() {
        let w = World::new();
        w.flow("f", "[[node]]\nid = \"go\"\nkind = \"manual\"\n[[node]]\nid = \"x\"\nkind = \"command\"\ncommand = \"fail.now\"\n[[wire]]\nfrom = \"go.out\"\nto = \"x.trigger\"\n");
        let mut e = w.engine();
        ask(&mut e, Request::Enable { name: "f".into(), params: Map::new() }).unwrap();
        ask(&mut e, Request::Start { name: "f".into(), input: json!({}) }).unwrap();
        until(&mut e, "the run", |e| going(e, "f") == 0);
        assert_eq!((w.ended()[0]["state"].clone(), w.ended()[0]["reason"].clone()), (json!("failed"), json!("x: it could not")));
    }

    fn slow_flow(concurrency: &str) -> String {
        format!(
            "[[node]]\nid = \"go\"\nkind = \"manual\"\n[[node]]\nid = \"w\"\nkind = \"command\"\ncommand = \"slow.wait\"\nargs = {{ ms = 200 }}\nconcurrency = {concurrency}\n[[wire]]\nfrom = \"go.out\"\nto = \"w.tag\"\n"
        )
    }

    #[test]
    fn a_busy_node_queues_drops_or_takes_the_latest() {
        for (how, calls, states) in
            [("\"queue\"", 3, ["done", "done", "done"]), ("\"drop\"", 1, ["done", "done", "done"]), ("\"latest\"", 3, ["done", "done", "done"]), ("3", 3, ["done", "done", "done"])]
        {
            let w = World::new();
            w.flow("s", &slow_flow(how));
            let mut e = w.engine();
            ask(&mut e, Request::Enable { name: "s".into(), params: Map::new() }).unwrap();
            let began = Instant::now();
            for i in 0..3 {
                ask(&mut e, Request::Start { name: "s".into(), input: json!(i) }).unwrap();
            }
            until(&mut e, how, |e| going(e, "s") == 0);
            let took = began.elapsed();
            let ended: Vec<Value> = w.ended().iter().map(|e| e["state"].clone()).collect();
            assert_eq!(ended, states.map(|s| json!(s)), "{how}");
            // A command can't be called back: latest stops waiting for it.
            std::thread::sleep(Duration::from_millis(450));
            assert_eq!(w.calls().len(), calls, "{how}");
            match how {
                "\"queue\"" => assert!(took >= Duration::from_millis(590), "one at a time: {took:?}"),
                "3" => assert!(took < Duration::from_millis(550), "side by side: {took:?}"),
                _ => {}
            }
            let tasks = ask(&mut e, Request::Log { name: "s".into(), run: Some(1) }).unwrap()["tasks"].clone();
            let first = tasks[0]["state"].as_str().unwrap().to_owned();
            assert_eq!(first, if how == "\"latest\"" { "cancelled" } else { "done" }, "{how}");
        }
    }

    #[test]
    fn fold_counts_across_runs_and_keeps_its_count_after_a_restart() {
        let w = World::new();
        let flow = r#"
[[node]]
id = "go"
kind = "manual"
[[node]]
id = "count"
kind = "fold"
[[node]]
id = "read"
kind = "snapshot"
[[node]]
id = "say"
kind = "command"
command = "note.two"
args = { a = "count" }
[[wire]]
from = "go.out"
to = ["count.in", "read.in"]
[[wire]]
from = "count.value"
to = "read.of"
[[wire]]
from = "read.out"
to = "say.b"
"#;
        w.flow("c", flow);
        {
            let mut e = w.engine();
            ask(&mut e, Request::Enable { name: "c".into(), params: Map::new() }).unwrap();
            for _ in 0..2 {
                ask(&mut e, Request::Start { name: "c".into(), input: json!({}) }).unwrap();
                until(&mut e, "a run", |e| going(e, "c") == 0);
            }
        }
        // Started again: enabled still, with its count kept.
        let mut e = w.engine();
        ask(&mut e, Request::Start { name: "c".into(), input: json!({}) }).unwrap();
        until(&mut e, "a run", |e| going(e, "c") == 0);
        let said: Vec<Value> = w.apps.calls.lock().unwrap().iter().map(|(_, a)| a["b"].clone()).collect();
        // The snapshot reads the count as it was just before the press, as
        // FRP's snapshot does.
        assert_eq!(said, [json!(0), json!(1), json!(2)]);
        assert_eq!(e.instances["c"].behaviors[&PortRef { node: "count".into(), port: "value".into() }].data, json!(3));
    }

    #[test]
    fn a_run_left_by_a_stopped_runtime_is_resumed_without_redoing_what_was_done() {
        for (on_restart, retried) in [("retry", true), ("fail", false)] {
            let w = World::new();
            w.flow(
                "r",
                &format!(
                    r#"
[[node]]
id = "go"
kind = "manual"
[[node]]
id = "first"
kind = "command"
command = "calc.double"
[[node]]
id = "second"
kind = "command"
command = "slow.wait"
args = {{ ms = 400 }}
on-restart = "{on_restart}"
[[wire]]
from = "go.out"
to = "first.n"
[[wire]]
from = "first.result"
to = "second.tag"
"#
                ),
            );
            {
                let mut e = w.engine();
                ask(&mut e, Request::Enable { name: "r".into(), params: Map::new() }).unwrap();
                ask(&mut e, Request::Start { name: "r".into(), input: json!(5) }).unwrap();
                until(&mut e, "the second task to start", |_| w.calls().len() == 2);
                // The runtime stops here, mid-run.
            }
            assert_eq!(w.calls(), ["calc.double", "slow.wait"]);
            let mut e = w.engine();
            until(&mut e, "the resumed run", |e| going(e, "r") == 0);
            let calls = w.calls();
            assert_eq!(calls.iter().filter(|c| *c == "calc.double").count(), 1, "the first, done before, is not run again");
            assert_eq!(calls.iter().filter(|c| *c == "slow.wait").count(), if retried { 2 } else { 1 }, "{on_restart}");
            let log = ask(&mut e, Request::Log { name: "r".into(), run: Some(1) }).unwrap();
            assert_eq!(log["state"], json!(if retried { "done" } else { "failed" }));
            assert_eq!(log["tasks"][1]["attempt"], json!(if retried { 2 } else { 1 }));
            assert_eq!(log["tasks"][1]["inputs"]["tag"]["value"], json!(10.0), "the second got the first's answer, from the log");
        }
    }

    #[test]
    fn a_run_is_stopped_at_its_time_limit() {
        let w = World::new();
        w.flow("l", "[limits]\nrun-seconds = 0.2\n[[node]]\nid = \"go\"\nkind = \"manual\"\n[[node]]\nid = \"p\"\nkind = \"program\"\nargv = [\"sleep\", \"10\"]\n[[wire]]\nfrom = \"go.out\"\nto = \"p.trigger\"\n");
        let mut e = w.engine();
        ask(&mut e, Request::Enable { name: "l".into(), params: Map::new() }).unwrap();
        ask(&mut e, Request::Start { name: "l".into(), input: json!({}) }).unwrap();
        until(&mut e, "the stop", |e| going(e, "l") == 0);
        assert_eq!((w.ended()[0]["state"].clone(), w.ended()[0]["reason"].clone()), (json!("stopped"), json!("it went on longer than 0.2 seconds")));
    }

    #[test]
    fn timers_delays_and_debounces_keep_time() {
        let w = World::new();
        w.flow(
            "t",
            r#"
[[node]]
id = "tick"
kind = "timer"
every = 0.1
[[node]]
id = "quiet"
kind = "debounce"
seconds = 0.35
[[node]]
id = "say"
kind = "command"
command = "note.two"
args = { b = 1 }
[[wire]]
from = "tick.tick"
to = "quiet.in"
[[wire]]
from = "quiet.out"
to = "say.a"
"#,
        );
        let mut e = w.engine();
        ask(&mut e, Request::Enable { name: "t".into(), params: Map::new() }).unwrap();
        until(&mut e, "a few ticks", |_| w.events.lock().unwrap().iter().filter(|(n, _)| n == "run-started").count() >= 5);
        assert!(w.calls().is_empty(), "ticks every 0.1 s never go quiet for 0.35 s");
        assert!(w.ended().len() >= 3, "each tick's run ends once a later one takes the debounce over");
        ask(&mut e, Request::Disable { name: "t".into() }).unwrap();
    }

    #[test]
    fn a_template_with_mistakes_is_not_enabled() {
        let w = World::new();
        w.flow("bad", "[[node]]\nid = \"go\"\nkind = \"manual\"\n[[node]]\nid = \"d\"\nkind = \"command\"\ncommand = \"calc.double\"\n[[wire]]\nfrom = \"go.out\"\nto = \"d.m\"\n");
        let mut e = w.engine();
        let err = ask(&mut e, Request::Enable { name: "bad".into(), params: Map::new() }).unwrap_err();
        assert!(err.contains("d has no input m (it has trigger, n)"), "{err}");
        assert!(ask(&mut e, Request::Enable { name: "../etc".into(), params: Map::new() }).unwrap_err().contains("not a flow's name"));
        assert_eq!(ask(&mut e, Request::List).unwrap(), json!([{ "name": "bad", "title": null, "enabled": false, "running": 0 }]));
    }
}
