//! What may run, and asking a person: grants, the outward rule, where
//! values came from, and the approvals queue that Approval nodes, "ask
//! each time" and untrusted targets all share.

use std::time::{Duration, Instant};

use neo_desktop::control::schema::{self, Effect, Type};
use serde_json::{Map, Value, json};

use super::{Engine, Instance, Task};
use crate::graph::{self, Kind, Node};
use crate::log::{ApprovalRow, Outputs, now};
use crate::value::{Trust, V, Yes, fill};

/// Whether a task may run.
pub(super) enum Verdict {
    /// Yes, using up these yeses (approval ids) that its values carried.
    Run(Vec<String>),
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
    /// What an answer must carry: random, made when the question is put,
    /// never logged or told in an event, and given only to the people's
    /// own apps (NeoShell, the editor) by `flow.approvals`.
    pub key: String,
}

/// Arguments named for who or what a call reaches: always targets,
/// whatever a command's schema says.
pub const TARGET_NAMES: [&str; 14] = ["to", "cc", "bcc", "recipient", "recipients", "address", "email", "target", "channel", "account", "payee", "amount", "url", "path"];

/// Whether a type holds a file or a web address, anywhere in it.
fn reaches(t: &Type) -> bool {
    match t {
        Type::Path | Type::Url | Type::File | Type::Image => true,
        Type::List(t) => reaches(t),
        Type::Record(ps) => ps.iter().any(|p| reaches(&p.ty)),
        _ => false,
    }
}

/// An outward call's target arguments, of those given: every one, unless
/// the command's schema marks it as none (`~body: text`, the text of a
/// message); one named as a target, typed as a path or a URL, or named in
/// the node's `targets` always is. In the order the command declares them.
pub fn targets(node: &Node, params: Option<&[schema::Param]>, given: &Map<String, Value>) -> Vec<String> {
    let extra: Vec<&str> = node.settings.get("targets").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut out: Vec<String> = given
        .keys()
        .filter(|k| k.as_str() != "trigger")
        .filter(|k| {
            let p = params.and_then(|ps| ps.iter().find(|p| &p.name == *k));
            extra.contains(&k.as_str()) || TARGET_NAMES.contains(&k.as_str()) || p.is_none_or(|p| p.target || reaches(&p.ty))
        })
        .cloned()
        .collect();
    out.sort_by_key(|k| place(params, k));
    out
}

fn place(params: Option<&[schema::Param]>, k: &str) -> usize {
    params.and_then(|ps| ps.iter().position(|p| p.name == k)).unwrap_or(usize::MAX)
}

/// A value as JSON for telling; a long one cut, saying that it was.
pub fn told(v: &Value) -> String {
    let text = v.to_string();
    let n = text.chars().count();
    if n <= 160 { text } else { format!("{}… (cut short: {n} characters in all)", text.chars().take(159).collect::<String>()) }
}

/// `Run mail.send with to = "a@b.c", subject = "Hi"`: exactly what a call
/// does, its arguments in the order the command declares them, each
/// target in full.
pub fn action(node: &Node, args: &Map<String, Value>, params: Option<&[schema::Param]>) -> String {
    let what = match node.text("command") {
        Some(c) => c.to_owned(),
        None if node.kind == Kind::Program => format!("the program `{}`", crate::grants::command_line(&crate::grants::argv_of(node))),
        None => node.id.clone(),
    };
    if args.is_empty() {
        return format!("Run {what}");
    }
    let full = targets(node, params, args);
    let mut keys: Vec<&String> = args.keys().collect();
    keys.sort_by_key(|k| place(params, k));
    let shown: Vec<String> = keys.iter().map(|k| format!("{k} = {}", if full.contains(k) { args[k.as_str()].to_string() } else { told(&args[k.as_str()]) })).collect();
    format!("Run {what} with {}", shown.join(", "))
}

/// What a program is given that a person is shown: all but its trigger.
fn program_args(task: &Task) -> Map<String, Value> {
    task.inputs.iter().filter(|(k, _)| k.as_str() != "trigger").map(|(k, v)| (k.clone(), v.data.clone())).collect()
}

/// Where each untrusted target came from.
fn untrusted(task: &Task, targets: &[String]) -> Vec<(String, String)> {
    targets
        .iter()
        .filter_map(|t| match task.inputs.get(t).map(|v| &v.trust) {
            Some(Trust::Untrusted(src)) => Some((t.clone(), src.clone())),
            _ => None,
        })
        .collect()
}

/// What a question is about, exactly, to know it again after a restart.
fn what(row: &ApprovalRow) -> String {
    json!([row.node, row.question, row.action, row.value.to_json(), row.sources]).to_string()
}

/// A random key, as hex.
pub(super) fn random_key() -> String {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        // No randomness to be had: a key no one can give.
        return "-".into();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Whether two keys are the same, in time that doesn't say how much of
/// them matched.
fn same_key(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

impl Engine {
    /// Whether `node` may run `task`: always within the grant; and, for an
    /// outward call not yet approved, only as the outward rule says.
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
                // Every file and site it would be given, wherever in its
                // arguments, within what was granted.
                for (k, v) in &args {
                    let ty = match params {
                        Some(ps) => match ps.iter().find(|p| &p.name == k) {
                            Some(p) => Some(&p.ty),
                            None => continue,
                        },
                        None => None,
                    };
                    let mut found = vec![];
                    crate::grants::places(ty, k, v, &mut found);
                    for p in found {
                        if !g.allows(&p) {
                            return Verdict::Refuse(match p {
                                crate::grants::Place::File(f) => format!("{name}'s {k} is {f}, outside the folders {flow} was granted ({})", words(&g.folders(), "none")),
                                crate::grants::Place::Site(u) => format!("{name}'s {k} is {u}, not on a site {flow} was granted ({})", words(&g.hosts(), "none")),
                            });
                        }
                    }
                }
                let t = targets(node, params, &args);
                self.outward_rule(inst, node, task, graph::effect_of(node, &inst.catalog), &args, params, &t)
            }
            Kind::Program => {
                let key = crate::grants::program_key(node, inst.feeds.contains_key(&crate::graph::PortRef { node: node.id.clone(), port: "args".into() }));
                if !g.has(&key) {
                    return Verdict::Refuse(format!("{flow} was not granted the program {}, so it was not run", &key["program:".len()..]));
                }
                if let Some(s) = crate::grants::secret_of(node)
                    && !g.has(&format!("secret:{s}"))
                {
                    return Verdict::Refuse(format!("{flow} was not granted the key “{s}”, so {} did not run", node.id));
                }
                let args = program_args(task);
                // Arguments added to its command line steer what runs.
                if !task.approved
                    && let Some(Trust::Untrusted(src)) = task.inputs.get("args").map(|v| &v.trust)
                {
                    return Verdict::Ask { action: action(node, &args, None), from: vec![("args".into(), src.clone())] };
                }
                let t: Vec<String> = args.keys().cloned().collect();
                self.outward_rule(inst, node, task, graph::effect_of(node, &inst.catalog), &args, None, &t)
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
                Verdict::Run(vec![])
            }
            _ => Verdict::Run(vec![]),
        }
    }

    /// An outward call runs with a person's yes to this very call; or, on
    /// a wire, when every value that made it fire carries a yes given in
    /// this run and not yet used by it, and no untrusted value is in a
    /// target. A call an agent makes, or one that was under way when the
    /// runtime stopped, always asks.
    #[allow(clippy::too_many_arguments)]
    fn outward_rule(&self, inst: &Instance, node: &Node, task: &Task, effect: Option<Effect>, args: &Map<String, Value>, params: Option<&[schema::Param]>, targets: &[String]) -> Verdict {
        if effect != Some(Effect::Outward) || task.approved {
            return Verdict::Run(vec![]);
        }
        let from = untrusted(task, targets);
        let asks = node.text("ask") == Some("each time");
        let yes = if task.reply.is_none() && !task.restarted { self.yeses(inst, node, task) } else { None };
        match yes {
            Some(uses) if !asks && from.is_empty() => Verdict::Run(uses),
            _ => Verdict::Ask { action: action(node, args, params), from },
        }
    }

    /// The yeses a firing's values carry, if every wired event input has
    /// one from this run that this node has not used.
    fn yeses(&self, inst: &Instance, node: &Node, task: &Task) -> Option<Vec<String>> {
        let wired = inst.joins.get(&node.id).filter(|w| !w.is_empty())?;
        let mut out = vec![];
        for port in wired {
            let y = task.inputs.get(port)?.yes.as_ref()?;
            if y.run != task.run || self.used.contains(&(inst.name.clone(), y.approval.clone(), node.id.clone())) {
                return None;
            }
            out.push(y.approval.clone());
        }
        Some(out)
    }

    /// Lets a task that may not run end at once with why: as trusted as
    /// what it was given, since why may quote it.
    pub(super) fn refuse(&mut self, instance: &str, node: &Node, task: Task, why: String) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let _ = inst.log.task_started(task.run, &node.id, task.n, task.attempt, &super::inputs_json(&task.inputs));
        let (run, n) = (task.run, task.n);
        let trust = crate::value::trust_of(task.inputs.values());
        inst.busy.entry(node.id.clone()).or_default().push(task);
        let out = Outputs::from([("error".to_owned(), V::with_trust(json!(why), trust))]);
        self.done(instance, run, &node.id, n, out);
    }

    /// An Approval node fires: its question waits for a person.
    pub(super) fn ask_node(&mut self, instance: &str, node: &Node, mut task: Task) {
        let value = task.inputs.get("value").cloned().unwrap_or_else(|| V::trusted(Value::Null));
        let mut sources: Vec<(String, String)> = match &value.trust {
            Trust::Untrusted(s) => vec![("value".into(), s.clone())],
            Trust::Trusted => vec![],
        };
        let question = match task.inputs.get("question") {
            Some(q) => {
                let text = q.data.as_str().map_or_else(|| q.data.to_string(), str::to_owned);
                match &q.trust {
                    // Words anyone could have written, shown as theirs.
                    Trust::Untrusted(s) => {
                        sources.push(("question".into(), s.clone()));
                        format!("(This question's words came from {s}, which anyone could have written.) {text}")
                    }
                    Trust::Trusted => text,
                }
            }
            None => fill(node.text("question").unwrap_or("Go on?"), &value.data),
        };
        let action = format!("{question} ({})", told(&value.data));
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
        let data = if node.kind == Kind::Program { Value::Object(program_args(&task)) } else { Value::Object(crate::nodes::command_args(node, &task.inputs).0) };
        let value = V::with_trust(data, crate::value::trust_of(task.inputs.values()));
        let mut question = if from.is_empty() {
            format!("Let {} do this?", self.instances.get(instance).map_or(instance, |i| if i.tpl.title.is_empty() { &i.name } else { &i.tpl.title }))
        } else {
            let came: Vec<String> = from.iter().map(|(a, s)| format!("{a} came from {s}")).collect();
            format!("Let it do this? Careful: {}, which anyone could have written.", came.join("; "))
        };
        if task.restarted {
            question = format!("The runtime stopped while this was being done, so it may already have been done once. {question}");
        }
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
        // The yes answers whose outputs are wired into the tool let it run:
        // never timeout, answer or a no.
        let yes = graph::yes_answers(guard);
        let allow: Vec<String> = inst.tpl.wires.iter().filter(|w| w.from.node == guard.id && yes.contains(&w.from.port) && w.to.iter().any(|t| t.node == tool.id)).map(|w| w.from.port.clone()).collect();
        let args = if tool.kind == Kind::Program { program_args(&task) } else { crate::nodes::command_args(tool, &task.inputs).0 };
        let value = V::with_trust(Value::Object(args.clone()), crate::value::trust_of(task.inputs.values()));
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
        let hidden = self.instances.get(instance).map(|i| i.log.hidden()).unwrap_or_default();
        let clean = |t: String| crate::secrets::scrub(&t, &hidden);
        let mut row = ApprovalRow {
            id: format!("{instance}/{run}/{node}/{n}"),
            run,
            node: node.to_owned(),
            n,
            question: clean(question),
            action: clean(action),
            value: V::with_trust(crate::secrets::scrub_json(&value.data, &hidden), value.trust),
            answers,
            form,
            sources: Value::Array(from.iter().map(|(a, s)| json!({ "arg": a, "source": s })).collect()),
            asked,
            deadline: asked + wait.as_secs_f64(),
            state: "waiting".into(),
            answer: None,
            by: None,
            fields: None,
            what: String::new(),
            used: false,
        };
        row.what = what(&row);
        row
    }

    /// Puts a question to the person, or takes up the same one asked before
    /// a restart: still waiting (as it was, with its deadline), or already
    /// answered. One about something else, or whose yes has been used, is
    /// not taken up: it is asked again, as a new question.
    fn raise(&mut self, instance: &str, mut row: ApprovalRow, purpose: Purpose) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let kept = inst.log.approval(&row.id).ok().flatten();
        let row = match kept {
            Some(k) if k.what == inst.log.cleaned(row.what.clone()) && !k.used && k.state != "stopped" && k.state != "superseded" => k,
            Some(k) => {
                if k.state == "waiting" {
                    let _ = inst.log.approval_ended(&k.id, "superseded", None, None, None);
                }
                row.id = inst.log.fresh_id(&row.id).unwrap_or_else(|_| format!("{}~{}", row.id, super::safety::random_key()));
                let _ = inst.log.approval_asked(&row);
                row
            }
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
        self.pending.insert(id.clone(), Pending { instance: instance.to_owned(), row, purpose, key: random_key() });
        if let Some((state, answer, by, fields)) = ended {
            let answer = if state == "timeout" { "timeout".to_owned() } else { answer.unwrap_or_else(|| "deny".into()) };
            self.finish(&id, &answer, by, fields.and_then(|f| f.as_object().cloned()).unwrap_or_default(), false);
        }
    }

    /// A person's answer, from `flow.answer`. `key` is the question's own
    /// key, which the socket always asks for; none only from within the
    /// runtime.
    pub(super) fn answer(&mut self, id: &str, answer: &str, fields: Map<String, Value>, by: Option<String>, key: Option<String>) -> Result<Value, String> {
        let p = self.pending.get(id).ok_or_else(|| format!("nothing is waiting for an answer as {id}: it may have been answered, or timed out"))?;
        if let Some(k) = &key
            && !same_key(k, &p.key)
        {
            return Err(format!("that is not {id}'s key: answer from NeoShell or Neo Flow's editor"));
        }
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
                let node = self.instances.get(&instance).and_then(|i| i.nodes.get(&p.row.node)).cloned();
                let yes = node.as_ref().is_some_and(|n| state == "answered" && graph::yes_answers(n).iter().any(|a| a == answer));
                let mut out = Outputs::new();
                if state == "timeout" {
                    out.insert("timeout".into(), p.row.value.kept());
                } else {
                    // Only a yes carries on as one; any other answer goes on
                    // with none, whatever the value had.
                    let mut v = p.row.value.kept();
                    if yes {
                        v.yes = Some(Yes { approval: id.to_owned(), run });
                    }
                    out.insert(answer.to_owned(), v);
                    out.insert("answer".into(), V::trusted(json!({ "answer": answer, "by": by, "fields": fields })));
                }
                self.done(&instance, run, &p.row.node, p.row.n, out);
            }
            Purpose::Call { node, n } => self.let_go(&instance, run, &node, n, id, state == "answered" && answer == "allow", said),
            Purpose::Guard { tool, n, allow } => self.let_go(&instance, run, &tool, n, id, state == "answered" && allow.iter().any(|a| a == answer), said),
        }
    }

    /// A task held for an answer: run it, or end it with what was said. A
    /// yes is marked used as its task starts.
    #[allow(clippy::too_many_arguments)]
    fn let_go(&mut self, instance: &str, run: i64, node_id: &str, n: u32, id: &str, yes: bool, said: String) {
        let Some(inst) = self.instances.get_mut(instance) else { return };
        let Some(node) = inst.nodes.get(node_id).cloned() else { return };
        let Some(busy) = inst.busy.get_mut(node_id) else { return };
        let Some(i) = busy.iter().position(|t| t.run == run && t.n == n && t.asking) else { return };
        let mut task = busy.remove(i);
        task.asking = false;
        if yes {
            let _ = inst.log.approval_used(id);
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
            self.drop_question(&id);
        }
    }

    /// One question goes away, unanswered.
    pub(super) fn drop_question(&mut self, id: &str) {
        if let Some(inst) = self.pending.get(id).and_then(|p| self.instances.get(&p.instance)) {
            let _ = inst.log.approval_ended(id, "stopped", None, None, None);
        }
        self.finish(id, "stopped", None, Map::new(), false);
    }

    /// A question as `flow.approvals` tells it; with its key only for the
    /// people's own apps.
    pub(super) fn approval_json(&self, p: &Pending, with_key: bool) -> Value {
        let mut v = p.row.to_json();
        v["flow"] = json!(p.instance);
        v["title"] = json!(self.instances.get(&p.instance).map(|i| i.tpl.title.clone()).unwrap_or_default());
        v["value"] = json!(told(&p.row.value.data));
        if let Some(o) = v.as_object_mut() {
            o.remove("what");
        }
        if with_key {
            v["key"] = json!(p.key);
        }
        v
    }
}

fn words(list: &[String], none: &str) -> String {
    if list.is_empty() { none.to_owned() } else { list.join(", ") }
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
