//! The runtime's own program: runs the enabled flows in the background
//! and answers `neo flow …` on its socket (prefix `flow`), as an app
//! answers `neo run`. `neo-flow` runs it; so can another program that
//! carries the runtime, as Neo Flow's editor does when `neo-flow` is not
//! installed beside it.

use std::sync::{Arc, Mutex};

use neo_desktop::control::{Commands, Control, Effect, Reply, ipc};
use crate::apps::IpcApps;
use crate::engine::{Config, Engine, Input, Request};
use serde_json::{Map, Value, json};

/// What the socket asks the runtime, with where its answer goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Ask(Request, Reply),
}

fn text(a: &neo_desktop::control::Args, i: usize) -> Result<String, String> {
    a.text(i)
}

/// The process that asked, if it is one of the people's own apps and not
/// one a flow started: only they answer questions and grant.
fn person(r: &Reply) -> Result<crate::peer::Peer, String> {
    match crate::peer::of(r.peer()) {
        Some(p) if p.is_peoples_app() => Ok(p),
        Some(p) if p.from_runtime => Err(format!("{} was started by a flow, and a flow can't answer its own questions or grant itself more", p.program)),
        _ => Err("answer and grant in NeoShell or Neo Flow's editor: a flow's programs can reach this socket too".into()),
    }
}

fn commands() -> Commands<Msg> {
    let ask = |r: Request, reply| Ok(Msg::Ask(r, reply));
    Commands::new("neo-flow", "flow")
        .query("list", "", "list {name: text, title?: text, enabled: bool, running: integer}", "Every flow in the flows folder, and whether it is enabled and running.", move |_, r| {
            ask(Request::List, r)
        })
        .effect(Effect::Read)
        .query("enable", "name: text, params?: json", "json", "Turns a flow on (its file is NAME.flow.toml), with values for its parameters; says what is wrong in it if it can't.", move |a, r| {
            let params = a.get(1).and_then(Value::as_object).cloned().unwrap_or_default();
            ask(Request::Enable { name: text(a, 0)?, params }, r)
        })
        .effect(Effect::Change)
        .query("disable", "name: text", "json", "Turns a flow off, stopping its runs.", move |a, r| ask(Request::Disable { name: text(a, 0)? }, r))
        .effect(Effect::Change)
        .query("start", "name: text, input?: json", "{flow: text, runs: list integer}", "Starts a run at the flow's manual nodes, which give INPUT.", move |a, r| {
            ask(Request::Start { name: text(a, 0)?, input: a.get(1).cloned().unwrap_or_else(|| json!({})) }, r)
        })
        .effect(Effect::Change)
        .query("stop", "name: text", "json", "Stops the flow's runs that are going, and the programs they started.", move |a, r| ask(Request::Stop { name: text(a, 0)? }, r))
        .effect(Effect::Change)
        .query("stop-all", "", "json", "Stops every run of every flow.", move |_, r| ask(Request::StopAll, r))
        .effect(Effect::Change)
        .query("status", "name: text", "json", "Whether the flow is enabled, what it is doing, and its latest runs.", move |a, r| ask(Request::Status { name: text(a, 0)? }, r))
        .effect(Effect::Read)
        .query("log", "name: text, run?: integer", "json", "One run (the latest, without RUN): every value its nodes gave and every task, with what it was given and what came of it.", move |a, r| {
            ask(Request::Log { name: text(a, 0)?, run: a.optional(1, neo_desktop::control::Args::number)?.map(|n| n as i64) }, r)
        })
        .effect(Effect::Read)
        .query("check", "path: path", "{ok: bool, title?: text, nodes?: integer, problems: list text, warnings?: list json, needs?: list json}", "Reads a template and says what is wrong in it, what may be a mistake though it runs (warnings), and what it needs.", move |a, r| {
            ask(Request::Check { path: a.path(0)? }, r)
        })
        .effect(Effect::Read)
        .query("palette", "", "list json", "Every kind of node there is, with its settings and ports, for an editor's palette.", move |_, r| ask(Request::Palette, r))
        .effect(Effect::Read)
        .query("approvals", "", "list json", "Every question waiting for a person: what it would do exactly, the answers, the form, and where untrusted values came from; to NeoShell and Neo Flow's editor, each one's key too.", move |_, r| {
            let keys = crate::peer::of(r.peer()).is_some_and(|p| p.is_peoples_app());
            ask(if keys { Request::ApprovalsWithKeys } else { Request::Approvals }, r)
        })
        .effect(Effect::Read)
        .query("answer", "id: text, answer: text, fields?: json, by?: text, key?: text", "{id: text, answer: text, by: text}", "Answers a question ID with ANSWER, and the form's FIELDS; KEY is the question's key, which flow.approvals gives only to NeoShell and Neo Flow's editor.", move |a, r| {
            let who = person(&r)?;
            let fields = a.get(2).and_then(Value::as_object).cloned().unwrap_or_default();
            let key = a.optional(4, neo_desktop::control::Args::text)?.ok_or("an answer needs the question's key: answer from NeoShell or Neo Flow's editor")?;
            ask(Request::Answer { id: text(a, 0)?, answer: text(a, 1)?, fields, by: Some(who.by()), key: Some(key) }, r)
        })
        .effect(Effect::Change)
        .query("needs", "name: text", "json", "What the flow needs, in plain words, and what it has been granted.", move |a, r| ask(Request::Needs { name: text(a, 0)? }, r))
        .effect(Effect::Read)
        .query("grant", "name: text, keys?: list text, by?: text", "json", "Grants the flow what it needs: all of it, or only KEYS (as flow.needs gives them).", move |a, r| {
            let who = person(&r)?;
            let keys = a.get(1).and_then(Value::as_array).map(|k| k.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
            ask(Request::Grant { name: text(a, 0)?, keys, by: Some(who.by()) }, r)
        })
        .effect(Effect::Change)
        .query("runs", "", "list {flow: text, title: text, run: integer, seconds: number, waiting_for_you: bool}", "Every run going, of every flow: for a stop switch.", move |_, r| ask(Request::Runs, r))
        .effect(Effect::Read)
        .event("run-started", "flow: text, run: integer, trigger: text", "A run started.")
        .event("run-resumed", "flow: text, run: integer", "A run left by a runtime that stopped was taken up again.")
        .event("run-ended", "flow: text, run: integer, state: done|failed|stopped, reason?: text", "A run ended.")
        .event("problem", "flow: text, error: text", "A flow could not start.")
        .event("value", "flow: text, run: integer, node: text, port: text, value: text, trusted: bool, from?: text", "A node gave a value (as JSON, cut short), and whether it can be trusted: for an editor to light its wire.")
        .event("node-state", "flow: text, run: integer, node: text, state: waiting|running|done|failed|waiting-for-you", "A node in a run began waiting, running, or ended.")
        .event("approval-asked", "id: text, flow: text, run: integer, node: text, question: text, action: text", "A question waits for a person: flow.approvals has the whole of it.")
        .event("approval-ended", "id: text, flow: text, run: integer, node: text, answer: text, by?: text", "A question was answered (ANSWER), timed out (timeout) or went with its run (stopped).")
        .event("grant-needed", "flow: text", "A flow waits for what it needs to be granted.")
}

/// The runtime's socket (prefix `flow`): what it answers, and the events
/// it tells.
pub struct Socket(Arc<Mutex<Control<Msg>>>);

impl Default for Socket {
    fn default() -> Self {
        Self::new()
    }
}

impl Socket {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Control::new(commands()))))
    }

    /// Where the runtime's events go: out on the socket.
    pub fn emitter(&self) -> crate::engine::Emit {
        let c = self.0.clone();
        Box::new(move |name, fields| {
            if let Ok(c) = c.lock() {
                c.emit(name, fields);
            }
        })
    }

    /// Starts answering, with the runtime that `tx` reaches.
    pub fn start(&self, tx: std::sync::mpsc::Sender<Input>) {
        let tx = Mutex::new(tx);
        if let Ok(mut c) = self.0.lock() {
            c.start_with(
                Arc::new(move |Msg::Ask(req, reply): Msg| {
                    let answer: crate::engine::Answer = Box::new(move |r| match r {
                        Ok(v) => reply.send(v),
                        Err(e) => reply.fail(e),
                    });
                    tx.lock().is_ok_and(|tx| tx.send(Input::Ask(req, answer)).is_ok())
                }),
                true,
            );
        }
    }
}

/// Runs the runtime with the program's arguments: none to run until
/// stopped, `--check FILE` to read a template and say what is wrong in it.
pub fn main(args: Vec<String>) {
    if args.first().map(String::as_str) == Some("secret") {
        match crate::secrets::cli(&args[1..], &crate::secrets::Keychain) {
            Ok(said) => println!("{said}"),
            Err(e) => {
                eprintln!("neo-flow: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if let [flag, path] = args.as_slice()
        && flag == "--check"
    {
        let apps = IpcApps { cache: crate::data_dir().join("flows").join(".schemas") };
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
            eprintln!("neo-flow: could not read {path}: {e}");
            std::process::exit(1)
        });
        match crate::graph::read(&text, &Map::new(), &crate::nodes::Apps::schemas(&apps)) {
            Ok(t) => println!("{path}: {} ({} nodes): no mistakes.", t.title, t.nodes.len()),
            Err(p) => {
                p.iter().for_each(|p| println!("{p}"));
                std::process::exit(1);
            }
        }
        return;
    }
    if ipc::ask("flow", &json!({ "hello": true })).is_ok() {
        eprintln!("neo-flow is running already.");
        return;
    }
    crate::peer::keep_descendants();
    let data = crate::data_dir().join("flows");
    let socket = Socket::new();
    let mut engine = Engine::new(Config::new(crate::flows_dir(), data.clone(), Arc::new(IpcApps { cache: data.join(".schemas") }), socket.emitter()));
    socket.start(engine.sender());
    eprintln!("neo-flow: flows from {}, runs kept in {}", crate::flows_dir().display(), data.display());
    engine.start_enabled();
    engine.run();
}
