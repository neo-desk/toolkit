//! Agent nodes in the engine: their calls, as tasks on threads of their
//! own, and their tool calls, which come back here to pass the same
//! checks as anything a wire runs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neo_desktop::control::schema;
use serde_json::{Map, Value, json};

use super::{Engine, Input, Task};
use crate::agent::{AgentCall, Limits, Meter, Step, ToolHost, ToolResult, ToolSpec, tool_name};
use crate::graph::{self, Kind, Node};
use crate::log::Outputs;
use crate::value::{Trust, V, fill, trust_of};

/// The tool that changes a memory's block.
pub const MEMORY_TOOL: &str = "memory_write";

/// How long an agent's tool call may wait for a person, at most.
const TOOL_WAIT: Duration = Duration::from_secs(3600);

/// What a tool's outputs say to the model, secrets scrubbed.
pub fn tool_result(out: &Outputs, hidden: &[String]) -> ToolResult {
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    let clean = |t: String| crate::secrets::scrub(&t, hidden);
    if let Some(e) = out.get("error") {
        return ToolResult::error(clean(text(&e.data)));
    }
    if let Some(r) = out.get("result") {
        return ToolResult::ok(clean(text(&r.data)));
    }
    if let Some(d) = out.get("done") {
        return ToolResult::ok(clean(format!("exit {}\n{}", d.data["exit"], d.data["stdout"].as_str().unwrap_or_default())));
    }
    ToolResult::ok("done")
}

/// The runtime, as an agent's tools see it.
struct Tools {
    tx: Mutex<Sender<Input>>,
    instance: String,
    run: i64,
    agent: String,
    specs: Vec<ToolSpec>,
    cancel: Arc<AtomicBool>,
    /// What the agent has seen so far: anything a tool gave back is
    /// untrusted.
    trust: Mutex<Trust>,
}

impl ToolHost for Tools {
    fn tools(&self) -> Vec<ToolSpec> {
        self.specs.clone()
    }

    fn call(&self, name: &str, args: Value) -> ToolResult {
        let (reply, answer) = channel();
        let trust = self.trust.lock().map(|t| t.clone()).unwrap_or(Trust::Untrusted("an agent".into()));
        let sent = self.tx.lock().is_ok_and(|tx| tx.send(Input::ToolCall { instance: self.instance.clone(), run: self.run, agent: self.agent.clone(), tool: name.to_owned(), args, trust, reply }).is_ok());
        if !sent {
            return ToolResult::error("the runtime has ended");
        }
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return ToolResult::error("the run was stopped");
            }
            match answer.recv_timeout(Duration::from_millis(200)) {
                Ok(r) => {
                    if name != MEMORY_TOOL
                        && let Ok(mut t) = self.trust.lock()
                    {
                        *t = t.and(&Trust::Untrusted(format!("tool {name}")));
                    }
                    return r;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return ToolResult::error("the run was stopped, or the flow turned off"),
            }
        }
    }
}

impl Engine {
    /// The tools an agent sees, each with the node it runs.
    pub(super) fn tool_specs(&self, instance: &str, agent: &str) -> Vec<(ToolSpec, String)> {
        let Some(inst) = self.instances.get(instance) else { return vec![] };
        let mut out: Vec<(ToolSpec, String)> = vec![];
        for id in inst.tools.get(agent).into_iter().flatten() {
            let Some(n) = inst.nodes.get(id) else { continue };
            let (base, spec) = match n.kind {
                Kind::Command => {
                    let c = n.text("command").unwrap_or_default();
                    let sch = inst.catalog.commands.get(c);
                    // What the flow fixed is left out: the model can't change it.
                    let fixed: Vec<&String> = n.settings.get("args").and_then(Value::as_object).map(|m| m.keys().collect()).unwrap_or_default();
                    let input = match sch.and_then(|s| s.params.as_deref()) {
                        Some(ps) => schema::object_schema(&ps.iter().filter(|p| !fixed.contains(&&p.name)).cloned().collect::<Vec<_>>()),
                        None => json!({ "type": "object", "additionalProperties": true }),
                    };
                    let effect = graph::effect_of(n, &inst.catalog);
                    let asks = matches!(effect, Some(schema::Effect::Outward)).then_some(" It reaches other people or can't be undone, so a person is asked before it runs; it may be refused.").unwrap_or("");
                    (c.to_owned(), (format!("Runs {c}.{asks}"), input))
                }
                Kind::Program => {
                    let line = crate::grants::command_line(&crate::grants::argv_of(n));
                    (n.id.clone(), (format!("Runs `{line}` with what you give on its standard input."), json!({ "type": "object", "properties": { "stdin": { "type": "string" } }, "additionalProperties": false })))
                }
                _ => continue,
            };
            // Each name once, the memory's own too, within 64 characters.
            let taken = |name: &str, out: &[(ToolSpec, String)]| name == MEMORY_TOOL || out.iter().any(|(t, _)| t.name == name);
            let mut name = tool_name(&base);
            if taken(&name, &out) {
                name = tool_name(&format!("{base}_{id}"));
            }
            let mut k = 2;
            while taken(&name, &out) {
                let tail = format!("_{k}");
                name = format!("{}{tail}", tool_name(&base).chars().take(64 - tail.len()).collect::<String>());
                k += 1;
            }
            out.push((ToolSpec { name, description: spec.0, input_schema: spec.1 }, id.clone()));
        }
        let blocks: Vec<String> = inst.memories.get(agent).into_iter().flatten().flat_map(|m| inst.memory.keys().filter(move |(node, _)| node == m).map(|(_, b)| b.clone())).collect();
        if !blocks.is_empty() {
            out.push((
                ToolSpec {
                    name: MEMORY_TOOL.into(),
                    description: "Changes one of your memory's blocks, kept between runs: give the block's name and all of its new text.".into(),
                    input_schema: json!({ "type": "object", "properties": { "block": { "type": "string", "enum": blocks }, "text": { "type": "string" } }, "required": ["block", "text"], "additionalProperties": false }),
                },
                String::new(),
            ));
        }
        out
    }

    /// An agent node's call starts: its prompt, its tools, its budget.
    pub(super) fn start_agent(&mut self, instance: &str, node: &Node, task: Task) {
        let backend_name = node.text("backend").unwrap_or("claude-code").to_owned();
        let Some(backend) = self.cfg.backends.get(&backend_name).cloned() else { return self.refuse(instance, node, task, format!("there is no backend {backend_name}")) };
        let specs: Vec<ToolSpec> = self.tool_specs(instance, &node.id).into_iter().map(|(s, _)| s).collect();
        let Some(inst) = self.instances.get(instance) else { return };
        // What it is asked.
        let record: Map<String, Value> = task.inputs.iter().map(|(k, v)| (k.clone(), v.data.clone())).collect();
        let prompt = match node.text("prompt") {
            Some(t) => fill(t, &Value::Object(record)),
            None => task.inputs.get("prompt").map(|p| p.data.as_str().map_or_else(|| p.data.to_string(), str::to_owned)).unwrap_or_default(),
        };
        let attachments = task.inputs.get("attachments").and_then(|a| a.data.as_array().cloned()).unwrap_or_default();
        // Its memory, in its system prompt.
        let mut system = node.text("system").unwrap_or_default().to_owned();
        let mut trust = trust_of(task.inputs.values());
        let mine: Vec<(&(String, String), &V)> = inst.memory.iter().filter(|((m, _), _)| inst.memories.get(&node.id).is_some_and(|ms| ms.contains(m))).collect();
        if !mine.is_empty() {
            system.push_str("\n\nYour memory, kept between runs (change a block with the memory_write tool):");
            for ((_, block), v) in &mine {
                system.push_str(&format!("\n\n## {block}\n{}", v.data.as_str().unwrap_or_default()));
                trust = trust.and(&v.trust);
            }
        }
        // Its key, handed to it alone.
        let secret = match crate::grants::secret_of(node) {
            Some(name) => match self.cfg.secrets.get(&name) {
                Ok(Some(v)) => {
                    inst.log.hide(&v);
                    Some(v)
                }
                Ok(None) => return self.refuse(instance, node, task, format!("there is no key “{name}” in the keychain: `neo-flow secret set {name}` keeps one")),
                Err(e) => return self.refuse(instance, node, task, e),
            },
            None => None,
        };
        // What is left of the budget.
        let b = inst.budget;
        let (run_tokens, run_dollars, run_turns) = inst.log.run_usage(task.run).unwrap_or((0, 0.0, 0));
        let (day_tokens, day_dollars) = inst.log.day_usage().unwrap_or((0, 0.0));
        let own_turns = node.settings.get("turns").and_then(Value::as_u64).unwrap_or(20);
        let limits = Limits {
            turns: own_turns.min(b.turns_per_run.saturating_sub(run_turns)),
            tokens: b.tokens_per_run.saturating_sub(run_tokens).min(b.tokens_per_day.saturating_sub(day_tokens)),
            dollars: (b.dollars_per_run - run_dollars).min(b.dollars_per_day - day_dollars),
        };
        let out_of = if day_tokens >= b.tokens_per_day || day_dollars >= b.dollars_per_day {
            Some("the flow's budget for today is used up".to_owned())
        } else if limits.turns == 0 || limits.tokens == 0 || limits.dollars <= 0.0 {
            Some("the run's budget is used up".to_owned())
        } else {
            None
        };
        if let Some(why) = out_of {
            let _ = self.tx.send(Input::StopRun { instance: instance.to_owned(), run: task.run, why: format!("{}: {why}", node.id) });
            return self.refuse(instance, node, task, why);
        }
        // Nothing of a secret in what the model reads.
        let hidden_now = inst.log.hidden();
        let prompt = crate::secrets::scrub(&prompt, &hidden_now);
        let system = crate::secrets::scrub(&system, &hidden_now);
        let attachments = attachments.iter().map(|a| crate::secrets::scrub_json(a, &hidden_now)).collect();
        let scratch = self.cfg.data.join(instance).join("scratch").join(format!("{}-{}-{}", task.run, node.id, task.n));
        let call = AgentCall { model: node.text("model").map(str::to_owned), system, prompt, attachments, secret, limits, tool_timeout: TOOL_WAIT, scratch: scratch.clone() };
        let hidden = inst.log.hidden();
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let _ = inst.log.task_started(task.run, &node.id, task.n, task.attempt, &super::inputs_json(&task.inputs));
        inst.busy.entry(node.id.clone()).or_default().push(task.clone());
        (self.cfg.emit)("node-state", json!({ "flow": instance, "run": task.run, "node": node.id, "state": "running" }));
        let host = Arc::new(Tools { tx: Mutex::new(self.tx.clone()), instance: instance.to_owned(), run: task.run, agent: node.id.clone(), specs, cancel: task.cancel.clone(), trust: Mutex::new(trust) });
        let (tx, models, id, instance, from) = (self.tx.clone(), self.cfg.models.clone(), node.id.clone(), instance.to_owned(), format!("agent {}", node.id));
        let _ = std::thread::Builder::new().name(format!("flow-agent-{id}")).spawn(move || {
            let Some(place) = models.enter(&backend_name, &task.cancel) else { return };
            let mut meter = Meter::new(call.limits);
            let mut transcript = vec![];
            // Charged as it goes, so that agents side by side share the
            // budget and a crash loses little of what was spent.
            let mut charged = (0u64, 0.0f64, 0u64);
            let outcome = backend.run(&call, host.clone(), &mut |s| {
                transcript.push(s.to_json());
                let r = meter.add(&s);
                if matches!(s, Step::Turn { .. } | Step::Cost(_)) {
                    let now = (meter.tokens, meter.dollars, meter.turns);
                    let _ = tx.send(Input::Usage { instance: instance.clone(), run: task.run, node: id.clone(), n: task.n, tokens: now.0 - charged.0, dollars: (now.1 - charged.1).max(0.0), turns: now.2 - charged.2 });
                    charged = now;
                }
                r
            }, &task.cancel);
            drop(place);
            let _ = std::fs::remove_dir_all(&scratch);
            if task.cancel.load(Ordering::SeqCst) {
                return;
            }
            // Out of budget: the run stops, with the reason.
            if let Some(over) = meter.over {
                let _ = tx.send(Input::StopRun { instance, run: task.run, why: format!("{id}: {over}") });
                return;
            }
            let trust = host.trust.lock().map(|t| t.clone()).unwrap_or(Trust::Untrusted(from.clone()));
            // What the agent says is as trusted as what it saw, and no more.
            let said = |v: Value| V::with_trust(v, match &trust { Trust::Trusted => Trust::Trusted, Trust::Untrusted(src) => Trust::Untrusted(format!("{from}, which read {src}")) });
            let mut out = Outputs::new();
            out.insert("transcript".into(), said(crate::secrets::scrub_json(&Value::Array(transcript), &hidden)));
            out.insert("stopped-why".into(), V::trusted(json!(outcome.stopped_why)));
            if let Some(a) = outcome.answer {
                out.insert("answer".into(), said(json!(crate::secrets::scrub(&a, &hidden))));
            }
            if let Some(e) = outcome.error {
                out.insert("error".into(), said(json!(crate::secrets::scrub(&e, &hidden))));
            }
            let _ = tx.send(Input::Done { instance, run: task.run, node: id, n: task.n, outputs: out });
        });
    }

    /// An agent calls a tool.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tool_call(&mut self, instance: &str, run: i64, agent: &str, tool: &str, args: Value, trust: Trust, reply: Sender<ToolResult>) {
        let specs = self.tool_specs(instance, agent);
        let Some((_, node_id)) = specs.iter().find(|(s, _)| s.name == tool) else {
            let _ = reply.send(ToolResult::error(format!("there is no tool {tool}")));
            return;
        };
        let node_id = node_id.clone();
        let Some(inst) = self.instances.get_mut(instance) else { return };
        if !inst.runs.contains_key(&run) {
            let _ = reply.send(ToolResult::error("the run was stopped"));
            return;
        }
        if tool == MEMORY_TOOL {
            let (block, text) = (args["block"].as_str().unwrap_or_default().to_owned(), crate::secrets::scrub(args["text"].as_str().unwrap_or_default(), &inst.log.hidden()));
            let Some(mem) = inst.memories.get(agent).into_iter().flatten().find(|m| inst.memory.contains_key(&((*m).clone(), block.clone()))).cloned() else {
                let _ = reply.send(ToolResult::error(format!("there is no block {block}")));
                return;
            };
            let v = V::with_trust(json!(text), match trust {
                Trust::Trusted => Trust::Trusted,
                Trust::Untrusted(_) => Trust::Untrusted(format!("agent {agent}")),
            });
            let _ = inst.log.save_state(&mem, &format!("block:{block}"), &v);
            inst.memory.insert((mem, block.clone()), v);
            let _ = reply.send(ToolResult::ok(format!("{block} is kept")));
            return;
        }
        let Some(node) = inst.nodes.get(&node_id).cloned() else { return };
        let Some(r) = inst.runs.get_mut(&run) else { return };
        let n = super::next_n(r, &node_id);
        // What the flow fixed is not the model's to change.
        let fixed: Vec<String> = node.settings.get("args").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default();
        if let Some(k) = args.as_object().and_then(|a| a.keys().find(|k| fixed.contains(k))) {
            let _ = reply.send(ToolResult::error(format!("{k} is set by the flow, and can't be given")));
            return;
        }
        // Nothing of a secret in what it gives, from here on.
        let args = crate::secrets::scrub_json(&args, &inst.log.hidden());
        // What the agent gave, as trusted as what it had seen.
        let arg_trust = match &trust {
            Trust::Trusted => Trust::Trusted,
            Trust::Untrusted(src) => Trust::Untrusted(format!("agent {agent}, which read {src}")),
        };
        let mut inputs = super::Inputs::new();
        match node.kind {
            Kind::Command => {
                for (k, v) in args.as_object().into_iter().flatten() {
                    inputs.insert(k.clone(), V::with_trust(v.clone(), arg_trust.clone()));
                }
            }
            _ => {
                if let Some(si) = args.get("stdin") {
                    inputs.insert("stdin".into(), V::with_trust(si.clone(), arg_trust.clone()));
                }
            }
        }
        // Done before, by a run played again: its answer, not a second call,
        // if it was given just what it is given now. Under way when the
        // runtime stopped: it may have been done, so an outward one asks.
        let mut restarted = false;
        if let Ok(Some(t)) = inst.log.task(run, &node_id, n) {
            let same = inst.log.task_inputs(run, &node_id, n).ok().flatten() == Some(inst.log.cleaned(super::inputs_json(&inputs).to_string()));
            if same && (t.state == "done" || t.state == "failed") {
                let _ = reply.send(tool_result(&t.result.unwrap_or_default(), &inst.log.hidden()));
                return;
            }
            restarted = same && t.state == "started" && graph::effect_of(&node, &inst.catalog) == Some(schema::Effect::Outward);
        }
        r.outstanding += 1;
        let mut task = Task::new(run, n, inputs, 1);
        task.reply = Some(reply);
        task.restarted = restarted;
        // The Approval node that guards it, if any, asks about this very call.
        let guard = inst.feeds.iter().filter(|(to, _)| to.node == node_id).find_map(|(_, from)| inst.nodes.get(&from.node).filter(|g| g.kind == Kind::Approval)).cloned();
        if let Some(g) = guard {
            // Within the grant first: nothing is asked that couldn't run.
            let mut probe = task.clone();
            probe.approved = true;
            if let super::safety::Verdict::Refuse(why) = self.verdict(self.instances.get(instance).expect("there"), &node, &probe) {
                return self.refuse(instance, &node, task, why);
            }
            return self.ask_guard(instance, &g, &node, task);
        }
        self.start_task(instance, &node, task);
    }
}

