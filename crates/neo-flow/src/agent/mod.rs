//! Agents: a model in a loop, reaching only the tools wired to it.
//!
//! The runtime hands a [`Backend`] one [`AgentCall`] at a time and a
//! [`ToolHost`] through which every tool call goes back to the runtime's
//! own thread, to be checked against the flow's grant, the outward rule
//! and where its values came from, exactly like a call made by a wire.
//! Claude Code reaches the tool host through a per-run MCP server
//! ([`mcp`]); the Anthropic API backend calls it directly.

pub mod anthropic;
pub mod claude;
pub mod mcp;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

/// A tool as the model sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolSpec {
    /// Letters, digits, `_` and `-`: `mail_send`.
    pub name: String,
    pub description: String,
    /// A JSON Schema object.
    pub input_schema: Value,
}

/// What came back from a tool.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolResult {
    pub fn ok(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: false }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self { text: text.into(), is_error: true }
    }
}

/// Where an agent's tool calls go: the runtime. A call blocks until the
/// runtime answers, which may be after a person has said yes or no.
pub trait ToolHost: Send + Sync {
    fn tools(&self) -> Vec<ToolSpec>;
    fn call(&self, name: &str, args: Value) -> ToolResult;
}

/// One thing that happened in an agent's loop, for its transcript and its
/// budget.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Text(String),
    ToolUse { id: String, name: String, input: Value },
    ToolResult { id: String, text: String, is_error: bool },
    /// One turn of the model: what it read and wrote, and what it cost if
    /// the backend knows.
    Turn { input_tokens: u64, output_tokens: u64, dollars: Option<f64> },
    /// What the whole call has cost so far, where the backend says so
    /// itself (Claude Code does, at its end).
    Cost(f64),
}

impl Step {
    pub fn to_json(&self) -> Value {
        match self {
            Step::Text(t) => json!({ "type": "text", "text": t }),
            Step::ToolUse { id, name, input } => json!({ "type": "tool_use", "id": id, "name": name, "input": input }),
            Step::ToolResult { id, text, is_error } => json!({ "type": "tool_result", "id": id, "text": text, "is_error": is_error }),
            Step::Turn { input_tokens, output_tokens, dollars } => json!({ "type": "turn", "input_tokens": input_tokens, "output_tokens": output_tokens, "dollars": dollars }),
            Step::Cost(d) => json!({ "type": "cost", "dollars": d }),
        }
    }
}

/// What one agent node is asked to do.
#[derive(Clone, Debug)]
pub struct AgentCall {
    pub model: Option<String>,
    pub system: String,
    pub prompt: String,
    pub attachments: Vec<Value>,
    /// The key from the keychain, for a backend that needs one.
    pub secret: Option<String>,
    /// What is left of its budget for this call.
    pub limits: Limits,
    /// How long a tool call may wait (for a person's answer).
    pub tool_timeout: Duration,
    /// Where it may keep files for this call (its MCP config).
    pub scratch: std::path::PathBuf,
}

/// How much an agent call may use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub turns: u64,
    pub tokens: u64,
    pub dollars: f64,
}

/// How a call ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub answer: Option<String>,
    /// `done`, or why it stopped: out of turns, out of budget, stopped.
    pub stopped_why: String,
    pub error: Option<String>,
}

/// Counts what a call uses and says when it must stop.
#[derive(Clone, Debug)]
pub struct Meter {
    pub limits: Limits,
    pub turns: u64,
    pub tokens: u64,
    pub dollars: f64,
    /// The budget's own words for what ran out, if it did.
    pub over: Option<String>,
}

impl Meter {
    pub fn new(limits: Limits) -> Self {
        Self { limits, turns: 0, tokens: 0, dollars: 0.0, over: None }
    }

    /// Counts a step; an error says what ran out.
    pub fn add(&mut self, step: &Step) -> Result<(), String> {
        if let Step::Turn { input_tokens, output_tokens, dollars } = step {
            self.turns += 1;
            self.tokens += input_tokens + output_tokens;
            self.dollars += dollars.unwrap_or(0.0);
        }
        if let Step::Cost(total) = step {
            self.dollars = self.dollars.max(*total);
        }
        let why = if self.turns > self.limits.turns {
            Some(format!("it used all {} turns it had", self.limits.turns))
        } else if self.tokens > self.limits.tokens {
            Some(format!("it used all {} tokens its budget allowed", self.limits.tokens))
        } else if self.dollars > self.limits.dollars {
            Some(format!("it spent the ${:.2} its budget allowed", self.limits.dollars))
        } else {
            None
        };
        match why {
            Some(w) => {
                self.over = Some(w.clone());
                Err(w)
            }
            None => Ok(()),
        }
    }
}

/// Runs agent calls: Claude Code, the Anthropic API, or a fake in tests.
pub trait Backend: Send + Sync {
    /// Runs one call to its end. `step` is told each thing that happens;
    /// when it answers with an error (a budget ran out) the backend stops
    /// at once and gives that as the reason. `cancel` set means stop now.
    fn run(&self, call: &AgentCall, tools: Arc<dyn ToolHost>, step: &mut dyn FnMut(Step) -> Result<(), String>, cancel: &AtomicBool) -> Outcome;
}

/// The backends by name, as agents' `backend` setting names them.
pub type Backends = HashMap<String, Arc<dyn Backend>>;

/// The real ones.
pub fn backends() -> Backends {
    let mut b: Backends = HashMap::new();
    b.insert("claude-code".into(), Arc::new(claude::ClaudeCode::find()));
    b.insert("anthropic".into(), Arc::new(anthropic::Api::default()));
    b
}

/// One queue per backend, shared by every flow, so that ten flows don't
/// start ten model calls at once.
pub struct Scheduler {
    limits: HashMap<String, usize>,
    busy: Mutex<HashMap<String, usize>>,
    freed: Condvar,
}

impl Scheduler {
    /// `limits` by backend; a backend not named gets 2.
    pub fn new(limits: HashMap<String, usize>) -> Self {
        Self { limits, busy: Mutex::default(), freed: Condvar::new() }
    }

    fn limit(&self, backend: &str) -> usize {
        self.limits.get(backend).copied().unwrap_or(2).max(1)
    }

    /// Waits for a place, or gives none if `cancel` is set first.
    pub fn enter(self: &Arc<Self>, backend: &str, cancel: &AtomicBool) -> Option<Place> {
        let mut busy = self.busy.lock().ok()?;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return None;
            }
            let n = busy.entry(backend.to_owned()).or_insert(0);
            if *n < self.limit(backend) {
                *n += 1;
                return Some(Place { sched: self.clone(), backend: backend.to_owned() });
            }
            busy = self.freed.wait_timeout(busy, Duration::from_millis(100)).ok()?.0;
        }
    }

    /// How many calls are running on `backend` now.
    pub fn running(&self, backend: &str) -> usize {
        self.busy.lock().map(|b| b.get(backend).copied().unwrap_or(0)).unwrap_or(0)
    }
}

/// A place in a backend's queue, given back when dropped.
pub struct Place {
    sched: Arc<Scheduler>,
    backend: String,
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Ok(mut busy) = self.sched.busy.lock()
            && let Some(n) = busy.get_mut(&self.backend)
        {
            *n = n.saturating_sub(1);
        }
        self.sched.freed.notify_all();
    }
}

/// A tool's name as models take it: `mail.send` as `mail_send`.
pub fn tool_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    n.chars().take(64).collect()
}

/// A model's price per million tokens read and written, from Anthropic's
/// list of 2026-12-10; unknown models are counted at the dearest.
pub fn price(model: &str) -> (f64, f64) {
    let m = model.to_ascii_lowercase();
    let table: [(&str, (f64, f64)); 10] = [
        ("fable-5-2", (8.0, 40.0)),
        ("mythos-5-2", (8.0, 40.0)),
        ("fable", (10.0, 50.0)),
        ("opus-5-6", (4.0, 20.0)),
        ("opus-5-5", (4.0, 20.0)),
        ("opus", (5.0, 25.0)),
        ("sonnet-4", (3.0, 15.0)),
        ("sonnet", (2.0, 10.0)),
        ("haiku-5", (0.10, 0.50)),
        ("haiku", (1.0, 5.0)),
    ];
    table.iter().find(|(k, _)| m.contains(k)).map_or((10.0, 50.0), |(_, p)| *p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meter_stops_at_its_budget() {
        let mut m = Meter::new(Limits { turns: 2, tokens: 1000, dollars: 0.5 });
        let turn = |i, o, d| Step::Turn { input_tokens: i, output_tokens: o, dollars: d };
        assert!(m.add(&turn(100, 100, Some(0.1))).is_ok());
        assert!(m.add(&Step::Text("x".into())).is_ok());
        assert!(m.add(&turn(100, 100, Some(0.1))).is_ok());
        assert_eq!(m.add(&turn(1, 1, None)).unwrap_err(), "it used all 2 turns it had");
        let mut m = Meter::new(Limits { turns: 9, tokens: 1000, dollars: 0.5 });
        assert!(m.add(&turn(900, 200, None)).unwrap_err().contains("1000 tokens"));
        let mut m = Meter::new(Limits { turns: 9, tokens: 10_000, dollars: 0.5 });
        assert!(m.add(&turn(1, 1, Some(0.6))).unwrap_err().contains("$0.50"));
    }

    #[test]
    fn the_scheduler_lets_in_only_so_many() {
        let s = Arc::new(Scheduler::new(HashMap::from([("x".to_owned(), 1)])));
        let cancel = AtomicBool::new(false);
        let a = s.enter("x", &cancel).unwrap();
        assert_eq!(s.running("x"), 1);
        let s2 = s.clone();
        let waited = std::thread::spawn(move || {
            let began = std::time::Instant::now();
            let _b = s2.enter("x", &AtomicBool::new(false)).unwrap();
            began.elapsed()
        });
        std::thread::sleep(Duration::from_millis(250));
        drop(a);
        assert!(waited.join().unwrap() >= Duration::from_millis(200));
        let _c = s.enter("x", &cancel).unwrap();
        cancel.store(true, Ordering::SeqCst);
        assert!(s.enter("x", &cancel).is_none(), "a stopped call gives up its wait");
        assert_eq!(tool_name("mail.send"), "mail_send");
        assert_eq!(price("claude-opus-5-6"), (4.0, 20.0));
    }
}
