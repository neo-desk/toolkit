//! What may run, and asking a person: grants, the outward rule, where
//! values came from, and the approvals queue that Approval nodes, "ask
//! each time" and untrusted targets all share.

use std::time::{Duration, Instant};

use neo_desktop::control::schema::{self, Effect, Type};
use serde_json::{Map, Value, json};

use super::{Engine, Instance, Task};
use crate::engine::summary;
use crate::graph::{self, Kind, Node};
use crate::log::{ApprovalRow, Outputs, now};
use crate::value::{Trust, V, fill};

/// Whether a task may run.
pub(super) enum Verdict {
    Run,
    /// Refused, with why, in words for the person.
    Refuse(String),
    /// Only with a person's yes to exactly this.
    Ask { action: String, from: Vec<(String, String)> },
}

/// What a question waits to let go on.
#[derive(Clone, Debug)]
pub(super) enum Purpose {
    /// An Approval node's own firing.
    Node,
    /// A command that runs only with a yes to this very call.
    Call { node: String, n: u32 },
    /// A tool call let through by the Approval node that guards its tool:
    /// the answers in `allow` let it run.
    Guard { tool: String, n: u32, allow: Vec<String> },
}

/// A question waiting for a person.
#[derive(Clone, Debug)]
pub struct Pending {
    pub instance: String,
    pub row: ApprovalRow,
    pub(super) purpose: Purpose,
}

/// Arguments named for who or what a call reaches: an untrusted value in
/// one of these always asks first.
pub const TARGET_NAMES: [&str; 14] = ["to", "cc", "bcc", "recipient", "recipients", "address", "email", "target", "channel", "account", "payee", "amount", "url", "path"];

/// An outward command's target arguments, of those given: by type (a path
/// or a URL), by name, or named in its `targets`. A command whose
/// arguments aren't known has all of them taken as targets.
pub fn targets(node: &Node, params: Option<&[schema::Param]>, given: &Map<String, Value>) -> Vec<String> {
    let extra: Vec<&str> = node.settings.get("targets").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    given
        .keys()
        .filter(|k| {
            let typed = params.and_then(|ps| ps.iter().find(|p| &p.name == *k)).map(|p| &p.ty);
            params.is_none() || matches!(typed, Some(Type::Path | Type::Url | Type::File | Type::Image)) || TARGET_NAMES.contains(&k.as_str()) || extra.contains(&k.as_str())
        })
        .cloned()
        .collect()
}

/// `mail.send with to = "a@b.c", subject = "Hi"`: exactly what a call
/// does, its arguments in the order the command declares them.
pub fn action(node: &Node, args: &Map<String, Value>, params: Option<&[schema::Param]>) -> String {
    let what = node.text("command").unwrap_or(&node.id).to_owned();
    if args.is_empty() {
        return format!("Run {what}");
    }
    let place = |k: &str| params.and_then(|ps| ps.iter().position(|p| p.name == k)).unwrap_or(usize::MAX);
    let mut keys: Vec<&String> = args.keys().collect();
    keys.sort_by_key(|k| place(k));
    let shown: Vec<String> = keys.iter().map(|k| format!("{k} = {}", summary(&args[k.as_str()]))).collect();
    format!("Run {what} with {}", shown.join(", "))
}

fn typed(p: &schema::Param) -> bool {
    matches!(p.ty, Type::Path | Type::File | Type::Image)
}

impl Engine {
    /// Whether `node` may run `task`: always within the grant; and, for an
    /// outward command not yet approved, only as the outward rule says.
    pub(super) fn verdict(&self, inst: &Instance, node: &Node, task: &Task) -> Verdict {
        let Some(g) = &inst.grant else { return Verdict::Refuse(format!("{} has not been granted what it needs", inst.name)) };
        let flow = &inst.name;
        match node.kind {
            Kind::Command => {
                let name = node.text("command").unwrap_or_default();
                if graph::own_command(name) {
                    return Verdict::Refuse(format!("a flow can't run Neo Flow's own {name}"));
                }
                if !g.command(name) {
                    return Verdict::Refuse(format!("{flow} was not granted {name}, so it was not run"));
                }
                let (args, _) = crate::nodes::command_args(node, &task.inputs);
                let schema = inst.catalog.commands.get(name);
                let params = schema.and_then(|s| s.params.as_deref());
                let folders = g.folders();
                let hosts = g.hosts();
                for (k, v) in &args {
                    let p = params.and_then(|ps| ps.iter().find(|p| &p.name == k));
                    let text = v.as_str().unwrap_or_default();
                    if !folders.is_empty() && p.is_some_and(typed) && !crate::grants::inside(text, &folders) {
                        return Verdict::Refuse(format!("{name}'s {k} is {text}, outside the folders {flow} was granted ({})", folders.join(", ")));
                    }
                    if !hosts.is_empty() && p.is_some_and(|p| p.ty == Type::Url) && !crate::grants::on_host(text, &hosts) {
                        return Verdict::Refuse(format!("{name}'s {k} is {text}, not on a site {flow} was granted ({})", hosts.join(", ")));
                    }
                }
                if graph::effect_of(node, &inst.catalog) != Some(Effect::Outward) || task.approved {
                    return Verdict::Run;
                }
                // Where each untrusted target came from.
                let mut from = vec![];
                for t in targets(node, params, &args) {
                    if let Some(Trust::Untrusted(src)) = task.inputs.get(&t).map(|v| &v.trust) {
                        from.push((t, src.clone()));
                    }
                }
                let asks = node.text("ask") == Some("each time");
                // A call an agent makes is approved only for itself: an
                // Approval node before the tool guards it by asking each time.
                let approved_before = task.reply.is_none() && graph::approved_upstream(&node.id, &inst.tpl.nodes, &inst.tpl.wires);
                if asks || !from.is_empty() || !approved_before { Verdict::Ask { action: action(node, &args, params), from } } else { Verdict::Run }
            }
            Kind::Program => {
                let key = format!("program:{}", crate::grants::command_line(&crate::grants::argv_of(node)));
                if g.has(&key) { Verdict::Run } else { Verdict::Refuse(format!("{flow} was not granted the program {}, so it was not run", &key["program:".len()..])) }
            }
            Kind::Agent => {
                let model = format!("model:{}", crate::grants::model_key(node));
                if !g.has(&model) {
                    return Verdict::Refuse(format!("{flow} was not granted {}, so {} did not run", &model["model:".len()..], node.id));
                }
                if let Some(s) = crate::grants::secret_of(node)
                    && !g.has(&format!("secret:{s}"))
                {
                    return Verdict::Refuse(format!("{flow} was not granted the key “{s}”, so {} did not run", node.id));
                }
                if !g.has("budget") {
                    return Verdict::Refuse(format!("{flow} was not granted a budget for models, so {} did not run", node.id));
                }
                Verdict::Run
            }
            _ => Verdict::Run,
        }
    }

    /// Lets a task that may not run end at once with why.
    pub(super) fn refuse(&mut self, instance: &str, node: &Node, task: Task, why: String) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let _ = inst.log.task_started(task.run, &node.id, task.n, task.attempt, &super::inputs_json(&task.inputs));
        let (run, n) = (task.run, task.n);
        inst.busy.entry(node.id.clone()).or_default().push(task);
        let out = Outputs::from([("error".to_owned(), V::trusted(json!(why)))]);
        self.done(instance, run, &node.id, n, out);
    }

    /// An Approval node fires: its question waits for a person.
    pub(super) fn ask_node(&mut self, instance: &str, node: &Node, mut task: Task) {
        let value = task.inputs.get("value").cloned().unwrap_or_else(|| V::trusted(Value::Null));
        let question = task.inputs.get("question").and_then(|q| q.data.as_str().map(str::to_owned)).unwrap_or_else(|| fill(node.text("question").unwrap_or("Go on?"), &value.data));
        let sources: Vec<(String, String)> = match &value.trust {
            Trust::Untrusted(s) => vec![("value".into(), s.clone())],
            Trust::Trusted => vec![],
        };
        let action = format!("{question} ({})", summary(&value.data));
        let row = self.row(instance, task.run, &node.id, task.n, question, action, value, graph::answers(node), form(node), &sources, node.seconds("timeout"));
        task.asking = true;
        let (run, n) = (task.run, task.n);
        if let Some(inst) = self.instances.get_mut(instance) {
            let _ = inst.log.task_started(run, &node.id, n, task.attempt, &super::inputs_json(&task.inputs));
            inst.busy.entry(node.id.clone()).or_default().push(task);
        }
        self.raise(instance, row, Purpose::Node);
    }

    /// A call that runs only with a yes to it.
    pub(super) fn ask_call(&mut self, instance: &str, node: &Node, mut task: Task, action: String, from: Vec<(String, String)>) {
        let value = V::trusted(Value::Object(crate::nodes::command_args(node, &task.inputs).0));
        let question = if from.is_empty() {
            format!("Let {} do this?", self.instances.get(instance).map_or(instance, |i| if i.tpl.title.is_empty() { &i.name } else { &i.tpl.title }))
        } else {
            let came: Vec<String> = from.iter().map(|(a, s)| format!("{a} came from {s}")).collect();
            format!("Let it do this? Careful: {}, which anyone could have written.", came.join("; "))
        };
        let row = self.row(instance, task.run, &node.id, task.n, question, action, value, vec!["allow".into(), "deny".into()], json!([]), &from, None);
        task.asking = true;
        if let Some(inst) = self.instances.get_mut(instance) {
            inst.busy.entry(node.id.clone()).or_default().push(task.clone());
        }
        self.raise(instance, row, Purpose::Call { node: node.id.clone(), n: task.n });
    }

    /// A tool call that its guarding Approval node must let through.
    pub(super) fn ask_guard(&mut self, instance: &str, guard: &Node, tool: &Node, mut task: Task) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let Some(r) = inst.runs.get_mut(&task.run) else { return };
        let n = super::next_n(r, &guard.id);
        // The answers whose outputs are wired into the tool let it run.
        // Not timeout: that is no one's yes.
        let allow: Vec<String> = inst.tpl.wires.iter().filter(|w| w.from.node == guard.id && w.from.port != "timeout" && w.from.port != "answer" && w.to.iter().any(|t| t.node == tool.id)).map(|w| w.from.port.clone()).collect();
        let args = crate::nodes::command_args(tool, &task.inputs).0;
        let value = V { data: Value::Object(args.clone()), trust: crate::value::trust_of(task.inputs.values()) };
        let sources: Vec<(String, String)> = task.inputs.iter().filter_map(|(k, v)| match &v.trust {
            Trust::Untrusted(s) => Some((k.clone(), s.clone())),
            Trust::Trusted => None,
        }).collect();
        let question = fill(guard.text("question").unwrap_or("Go on?"), &value.data);
        let params = tool.text("command").and_then(|c| self.instances.get(instance)?.catalog.commands.get(c)?.params.clone());
        let act = action(tool, &args, params.as_deref());
        let row = self.row(instance, task.run, &guard.id, n, question, act, value, graph::answers(guard), form(guard), &sources, guard.seconds("timeout"));
        task.asking = true;
        let tool_n = task.n;
        if let Some(inst) = self.instances.get_mut(instance) {
            inst.busy.entry(tool.id.clone()).or_default().push(task);
        }
        self.raise(instance, row, Purpose::Guard { tool: tool.id.clone(), n: tool_n, allow });
    }

    #[allow(clippy::too_many_arguments)]
    fn row(&self, instance: &str, run: i64, node: &str, n: u32, question: String, action: String, value: V, answers: Vec<String>, form: Value, from: &[(String, String)], timeout: Option<Duration>) -> ApprovalRow {
        let asked = now();
        let wait = timeout.filter(|d| !d.is_zero()).unwrap_or(Duration::from_secs(3600));
        ApprovalRow {
            id: format!("{instance}/{run}/{node}/{n}"),
            run,
            node: node.to_owned(),
            n,
            question,
            action,
            value,
            answers,
            form,
            sources: Value::Array(from.iter().map(|(a, s)| json!({ "arg": a, "source": s })).collect()),
            asked,
            deadline: asked + wait.as_secs_f64(),
            state: "waiting".into(),
            answer: None,
            by: None,
            fields: None,
        }
    }

    /// Puts a question to the person, or takes up the same one asked before
    /// a restart: still waiting (as it was, with its deadline), or already
    /// answered.
    fn raise(&mut self, instance: &str, row: ApprovalRow, purpose: Purpose) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let kept = inst.log.approval(&row.id).ok().flatten();
        let row = match kept {
            Some(k) => k,
            None => {
                let _ = inst.log.approval_asked(&row);
                row
            }
        };
        if let Some(r) = inst.runs.get_mut(&row.run) {
            r.waiting_since.get_or_insert_with(Instant::now);
        }
        let id = row.id.clone();
        let ended = (row.state != "waiting").then(|| (row.state.clone(), row.answer.clone(), row.by.clone(), row.fields.clone()));
        (self.cfg.emit)("node-state", json!({ "flow": instance, "run": row.run, "node": row.node, "state": "waiting-for-you" }));
        (self.cfg.emit)("approval-asked", json!({ "id": id, "flow": instance, "run": row.run, "node": row.node, "question": row.question, "action": row.action }));
        self.pending.insert(id.clone(), Pending { instance: instance.to_owned(), row, purpose });
        if let Some((state, answer, by, fields)) = ended {
            let answer = if state == "timeout" { "timeout".to_owned() } else { answer.unwrap_or_else(|| "deny".into()) };
            self.finish(&id, &answer, by, fields.and_then(|f| f.as_object().cloned()).unwrap_or_default(), false);
        }
    }

    /// A person's answer, from `flow.answer`.
    pub(super) fn answer(&mut self, id: &str, answer: &str, fields: Map<String, Value>, by: Option<String>) -> Result<Value, String> {
        let p = self.pending.get(id).ok_or_else(|| format!("nothing is waiting for an answer as {id}: it may have been answered, or timed out"))?;
        if !p.row.answers.iter().any(|a| a == answer) {
            return Err(format!("the answers are {}", p.row.answers.join(", ")));
        }
        let mut clean = Map::new();
        for f in p.row.form.as_array().into_iter().flatten() {
            let name = f["name"].as_str().unwrap_or_default();
            let optional = f["optional"].as_bool().unwrap_or(true);
            match fields.get(name) {
                Some(v) => {
                    let ty = schema::parse_type(f["type"].as_str().unwrap_or("any")).unwrap_or(Type::Any);
                    clean.insert(name.to_owned(), ty.coerce(v).map_err(|e| format!("{name} should be {e}"))?);
                }
                None if !optional => return Err(format!("{name} needs filling in")),
                None => {}
            }
        }
        let by = by.filter(|b| !b.trim().is_empty()).unwrap_or_else(|| crate::grants::someone("the socket"));
        self.finish(id, answer, Some(by.clone()), clean, true);
        Ok(json!({ "id": id, "answer": answer, "by": by }))
    }

    /// Ends a question: answered, timed out or stopped, and lets go on
    /// what it held.
    pub(super) fn finish(&mut self, id: &str, answer: &str, by: Option<String>, fields: Map<String, Value>, write: bool) {
        let Some(p) = self.pending.remove(id) else { return };
        let instance = p.instance.clone();
        let run = p.row.run;
        let state = match answer {
            "timeout" => "timeout",
            "stopped" => "stopped",
            _ => "answered",
        };
        let still_asking = self.pending.values().any(|q| q.instance == instance && q.row.run == run);
        if let Some(inst) = self.instances.get_mut(&instance) {
            if write {
                let _ = inst.log.approval_ended(id, state, (state == "answered").then_some(answer), by.as_deref(), Some(&Value::Object(fields.clone())));
            }
            if !still_asking
                && let Some(r) = inst.runs.get_mut(&run)
                && let Some(since) = r.waiting_since.take()
            {
                r.waited += since.elapsed();
            }
        }
        (self.cfg.emit)("approval-ended", json!({ "id": id, "flow": instance, "run": run, "node": p.row.node, "answer": answer, "by": by }));
        if state == "stopped" {
            return;
        }
        let said = match (&by, state) {
            (_, "timeout") => format!("No one answered within {} minutes, so it was not done: {}", ((p.row.deadline - p.row.asked) / 60.0).round(), p.row.action),
            (Some(b), _) => format!("{b} answered {answer} to: {}", p.row.action),
            (None, _) => format!("The answer was {answer} to: {}", p.row.action),
        };
        match p.purpose {
            Purpose::Node => {
                let mut out = Outputs::new();
                if state == "timeout" {
                    out.insert("timeout".into(), p.row.value.clone());
                } else {
                    out.insert(answer.to_owned(), p.row.value.clone());
                    out.insert("answer".into(), V::trusted(json!({ "answer": answer, "by": by, "fields": fields })));
                }
                self.done(&instance, run, &p.row.node, p.row.n, out);
            }
            Purpose::Call { node, n } => self.let_go(&instance, run, &node, n, state == "answered" && answer == "allow", said),
            Purpose::Guard { tool, n, allow } => self.let_go(&instance, run, &tool, n, state == "answered" && allow.iter().any(|a| a == answer), said),
        }
    }

    /// A task held for an answer: run it, or end it with what was said.
    fn let_go(&mut self, instance: &str, run: i64, node_id: &str, n: u32, yes: bool, said: String) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let Some(node) = inst.nodes.get(node_id).cloned() else { return };
        let Some(busy) = inst.busy.get_mut(node_id) else { return };
        let Some(i) = busy.iter().position(|t| t.run == run && t.n == n && t.asking) else { return };
        let mut task = busy.remove(i);
        task.asking = false;
        if yes {
            task.approved = true;
            self.start_task(instance, &node, task);
        } else {
            self.refuse(instance, &node, task, said);
        }
    }

    /// Questions whose time is up.
    pub(super) fn time_out(&mut self) {
        let t = now();
        let due: Vec<String> = self.pending.iter().filter(|(_, p)| p.row.deadline <= t).map(|(id, _)| id.clone()).collect();
        for id in due {
            self.finish(&id, "timeout", None, Map::new(), true);
        }
    }

    /// A stopped run's questions go away.
    pub(super) fn drop_questions(&mut self, instance: &str, run: i64) {
        let ids: Vec<String> = self.pending.iter().filter(|(_, p)| p.instance == instance && p.row.run == run).map(|(id, _)| id.clone()).collect();
        for id in ids {
            if let Some(inst) = self.instances.get(instance) {
                let _ = inst.log.approval_ended(&id, "stopped", None, None, None);
            }
            self.finish(&id, "stopped", None, Map::new(), false);
        }
    }

    pub(super) fn approval_json(&self, p: &Pending) -> Value {
        let mut v = p.row.to_json();
        v["flow"] = json!(p.instance);
        v["title"] = json!(self.instances.get(&p.instance).map(|i| i.tpl.title.clone()).unwrap_or_default());
        v["value"] = json!(summary(&p.row.value.data));
        v
    }
}

/// An Approval node's form: its `fields` as `[{name, type, optional}]`.
fn form(node: &Node) -> Value {
    Value::Array(
        node.settings
            .get("fields")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(k, t)| {
                let t = t.as_str().unwrap_or("text");
                json!({ "name": k, "type": t.trim_end_matches('?'), "optional": t.ends_with('?') })
            })
            .collect(),
    )
}
