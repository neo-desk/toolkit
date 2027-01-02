//! What each kind of node does with what reaches it: the pure ones worked
//! out at once, the effectful ones (commands and programs) run as tasks.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::graph::{Kind, Node};
use crate::log::Outputs;
use crate::value::{V, fill, pick, trust_of};

/// What reached a node at one firing, by input port, behaviors read then.
pub type Inputs = BTreeMap<String, V>;

fn one(port: &str, v: V) -> Outputs {
    Outputs::from([(port.to_owned(), v)])
}

/// A source's outputs for what started the run.
pub fn source(node: &Node, v: &V) -> Outputs {
    match node.kind {
        Kind::Event => {
            let mut out = Outputs::new();
            if let Value::Object(fields) = &v.data {
                for (k, f) in fields {
                    out.insert(k.clone(), v.derive(f.clone()));
                }
            }
            out.insert("event".into(), v.clone());
            out
        }
        Kind::Timer => one("tick", v.clone()),
        _ => one("out", v.clone()),
    }
}

/// A pure node's outputs, and the behaviors it holds after (`value` of a
/// fold or a hold). `state` is what it held before.
pub fn pure(node: &Node, inputs: &Inputs, state: Option<&V>) -> (Outputs, Option<V>) {
    let input = || inputs.get("in").cloned().unwrap_or_else(|| V::trusted(Value::Null));
    match node.kind {
        Kind::Map => {
            let i = input();
            let out = if let Some(path) = node.text("pick") {
                i.derive(pick(&i.data, path).cloned().unwrap_or(Value::Null))
            } else if let Some(t) = node.text("template") {
                i.derive(Value::String(fill(t, &i.data)))
            } else {
                // A constant: what the template's writer typed, given in
                // this firing (with its yes, if it had one).
                V { yes: i.yes.clone(), ..V::trusted(node.settings.get("value").cloned().unwrap_or(Value::Null)) }
            };
            (one("out", out), None)
        }
        Kind::Filter => {
            let i = input();
            let field = node.text("field").map_or(Some(&i.data), |f| pick(&i.data, f));
            let pass = passes(node, field);
            (if pass { one("out", i) } else { Outputs::new() }, None)
        }
        Kind::Merge => (inputs.values().next().cloned().map(|v| one("out", v)).unwrap_or_default(), None),
        Kind::Fold => {
            let i = input();
            let op = node.text("op").unwrap_or("count");
            let init = || {
                V::trusted(node.settings.get("init").cloned().unwrap_or(match op {
                    "count" => json!(0),
                    "sum" => json!(0.0),
                    "collect" => json!([]),
                    _ => Value::Null,
                }))
            };
            let before = state.cloned().unwrap_or_else(init);
            let item = node.text("field").and_then(|f| pick(&i.data, f)).cloned().unwrap_or_else(|| i.data.clone());
            let after = match op {
                // How many came says something of what came.
                "count" => V::with_trust(json!(before.data.as_i64().unwrap_or(0) + 1), trust_of([&before, &i])),
                "sum" => V::with_trust(json!(before.data.as_f64().unwrap_or(0.0) + item.as_f64().unwrap_or(0.0)), trust_of([&before, &i])),
                "collect" => {
                    let mut items = before.data.as_array().cloned().unwrap_or_default();
                    items.push(item);
                    if let Some(keep) = node.number("keep") {
                        let keep = keep.max(1.0) as usize;
                        let cut = items.len().saturating_sub(keep);
                        items.drain(..cut);
                    }
                    V::with_trust(Value::Array(items), trust_of([&before, &i]))
                }
                _ => i.derive(item),
            };
            // What a behavior keeps carries no yes: one yes covers one firing.
            let after = after.kept();
            (Outputs::from([("value".to_owned(), after.clone()), ("changed".to_owned(), after.clone())]), Some(after))
        }
        Kind::Hold => {
            let i = input().kept();
            (one("value", i.clone()), Some(i))
        }
        Kind::Snapshot => {
            let i = input();
            let of = inputs.get("of").cloned().unwrap_or_else(|| V::trusted(node.settings.get("init").cloned().unwrap_or(Value::Null)));
            let out = if node.settings.get("both").and_then(Value::as_bool) == Some(true) { V::with_trust(json!({ "event": i.data, "value": of.data }), trust_of([&i, &of])) } else { of.kept() };
            (one("out", out), None)
        }
        Kind::Gate => {
            let open = inputs.get("open").is_some_and(|o| o.data == Value::Bool(true));
            (if open { one("out", input()) } else { Outputs::new() }, None)
        }
        // Not pure: handled by the engine.
        _ => (Outputs::new(), None),
    }
}

fn passes(node: &Node, field: Option<&Value>) -> bool {
    let s = &node.settings;
    let num = field.and_then(|f| f.as_f64().or_else(|| f.as_str().and_then(|s| s.trim().parse().ok())));
    if let Some(want) = s.get("equals")
        && field != Some(want)
    {
        return false;
    }
    if let Some(not) = s.get("not")
        && field == Some(not)
    {
        return false;
    }
    if let Some(pattern) = s.get("matches").and_then(Value::as_str) {
        let text = match field {
            Some(Value::String(t)) => t.clone(),
            Some(other) => other.to_string(),
            None => return false,
        };
        if !neo_desktop::control::glob::matches(pattern, &text) {
            return false;
        }
    }
    if let Some(above) = s.get("above").and_then(Value::as_f64)
        && !num.is_some_and(|n| n > above)
    {
        return false;
    }
    if let Some(below) = s.get("below").and_then(Value::as_f64)
        && !num.is_some_and(|n| n < below)
    {
        return false;
    }
    if let Some(exists) = s.get("exists").and_then(Value::as_bool)
        && exists != field.is_some_and(|f| !f.is_null())
    {
        return false;
    }
    true
}

/// What an app can be asked, by the runtime: the apps' sockets, or a fake
/// in tests.
pub trait Apps: Send + Sync + 'static {
    /// Runs a command with its arguments by name, and gives its answer.
    fn run(&self, command: &str, args: Map<String, Value>) -> Result<Value, String>;
    /// A setting as it stands.
    fn get(&self, app: &str, setting: &str) -> Result<Value, String>;
    /// Calls `each` with each of the app's events (`{"event", "fields"}`)
    /// until the app ends or `each` says to stop. Returns at once with an
    /// error if the app is not running.
    fn watch(&self, app: &str, each: &mut dyn FnMut(&Value) -> bool) -> Result<(), String>;
    /// What the apps' commands and events take and give, as far as known.
    fn schemas(&self) -> crate::graph::Schemas;
}

/// A command node's arguments: its `args` table with what was wired laid
/// over it.
pub fn command_args(node: &Node, inputs: &Inputs) -> (Map<String, Value>, crate::value::Trust) {
    let mut args = node.settings.get("args").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut wired = vec![];
    for (k, v) in inputs {
        if k != "trigger" {
            args.insert(k.clone(), v.data.clone());
            wired.push(v);
        }
    }
    (args, trust_of(wired))
}

/// Runs a command task.
pub fn run_command(apps: &dyn Apps, node: &Node, inputs: &Inputs) -> Outputs {
    let command = node.text("command").unwrap_or_default();
    let (args, _) = command_args(node, inputs);
    match apps.run(command, args) {
        Ok(v) => one("result", V::untrusted(v, command)),
        Err(e) => one("error", V::untrusted(json!(e), command)),
    }
}

/// How a program task is started, for the log.
pub struct Started {
    pub pid: u32,
    pub argv: Vec<String>,
}

/// An environment variable's name for an input or `env` key: `FLOW_SECONDS`.
pub fn env_name(key: &str) -> String {
    format!("FLOW_{}", key.to_ascii_uppercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_"))
}

fn env_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `~/x` with the home folder put in.
fn expand(p: &str) -> std::path::PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => neo_desktop::fs::home_dir().join(rest),
        None => std::path::PathBuf::from(p),
    }
}

/// The default time a program may take.
pub const PROGRAM_TIMEOUT: Duration = Duration::from_secs(60);

/// Runs a program task: its argv as written (nothing is put into it, so
/// nothing wired can change what runs), the `args` input after it, the
/// other inputs and `env` as `FLOW_…` variables, `stdin` to its input.
/// It gets a process group of its own, so that it and whatever it starts
/// are stopped together at its time limit or when `cancel` is set.
pub fn run_program(node: &Node, inputs: &Inputs, secret_env: &[(String, String)], cancel: &Arc<AtomicBool>, started: &mut dyn FnMut(Started)) -> Outputs {
    let from = format!("program {}", node.id);
    let fail = |why: String| one("error", V::untrusted(json!(why), from.clone()));
    let mut argv: Vec<String> = node.settings.get("argv").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    if let Some(extra) = inputs.get("args") {
        match &extra.data {
            Value::Array(a) => argv.extend(a.iter().map(env_value)),
            Value::Null => {}
            one => argv.push(env_value(one)),
        }
    }
    let Some((program, rest)) = argv.split_first() else { return fail("it has no program to run".into()) };
    let mut cmd = neo_desktop::command(program);
    cmd.args(rest).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    if let Some(cwd) = node.text("cwd") {
        cmd.current_dir(expand(cwd));
    }
    if let Some(env) = node.settings.get("env").and_then(Value::as_object) {
        for (k, v) in env {
            cmd.env(env_name(k), env_value(v));
        }
    }
    for (k, v) in inputs {
        if !matches!(k.as_str(), "trigger" | "args" | "stdin") {
            cmd.env(env_name(k), env_value(&v.data));
        }
    }
    // A secret its node names: in its environment, and nowhere it is logged.
    for (k, v) in secret_env {
        cmd.env(k, v);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return fail(format!("could not start {program}: {e}")),
    };
    crate::peer::started(child.id());
    started(Started { pid: child.id(), argv: argv.clone() });
    let stdin_text = inputs.get("stdin").map(|v| env_value(&v.data)).unwrap_or_default();
    if let Some(mut si) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = si.write_all(stdin_text.as_bytes());
        });
    }
    let read = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut r) = r {
                let mut buf = vec![];
                let _ = r.read_to_end(&mut buf);
                s = String::from_utf8_lossy(&buf).into_owned();
            }
            s
        })
    };
    let out_reader = read(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err_reader = read(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let timeout = node.seconds("timeout").unwrap_or(PROGRAM_TIMEOUT);
    let began = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(e) => break Err(format!("could not wait for {program}: {e}")),
        }
        if cancel.load(Ordering::SeqCst) {
            kill_group(&mut child);
            break Err("it was stopped".into());
        }
        if began.elapsed() > timeout {
            kill_group(&mut child);
            break Err(format!("it took longer than {} seconds, and was stopped with what it had started", timeout.as_secs_f32()));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    let status = match status {
        Ok(s) => s,
        Err(why) => return fail(why),
    };
    let exit = status.code().unwrap_or(-1);
    let u = |v: Value| V::untrusted(v, from.clone());
    let mut out = Outputs::new();
    out.insert("done".into(), u(json!({ "exit": exit, "stdout": stdout, "stderr": stderr })));
    out.insert("stdout".into(), u(json!(stdout.trim_end_matches('\n'))));
    out.insert("lines".into(), u(json!(stdout.lines().collect::<Vec<_>>())));
    out.insert("exit".into(), u(json!(exit)));
    if node.text("output") == Some("json") {
        match serde_json::from_str::<Value>(stdout.trim()) {
            Ok(v) => {
                out.insert("json".into(), u(v));
            }
            Err(e) => {
                out.insert("error".into(), u(json!(format!("{program} did not print JSON: {e}"))));
            }
        }
    }
    if exit != 0 {
        let said = stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        out.insert("error".into(), u(json!(if said.is_empty() { format!("{program} ended with {exit}") } else { format!("{program} ended with {exit}: {said}") })));
    }
    out
}

/// Stops a program and everything it started.
fn kill_group(child: &mut std::process::Child) {
    kill_tree(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// Kills a process and the ones it started: its process group on Linux
/// and macOS (programs are started in a group of their own), its tree on
/// Windows. Says whether that worked.
fn kill_tree(pid: u32) -> bool {
    let quiet = |mut c: std::process::Command| {
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        c.status().is_ok_and(|s| s.success())
    };
    #[cfg(unix)]
    {
        let mut c = std::process::Command::new("kill");
        c.args(["-KILL", "--", &format!("-{pid}")]);
        quiet(c)
    }
    #[cfg(windows)]
    {
        let mut c = neo_desktop::command("taskkill");
        c.args(["/T", "/F", "/PID", &pid.to_string()]);
        quiet(c)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pid, quiet);
        false
    }
}

/// Stops a program a runtime that stopped left running, if the process
/// with that number is still the one it started (its command line is the
/// same). Says whether it did.
pub fn stop_orphan(pid: i64, argv: &Value) -> bool {
    let want: Vec<String> = argv.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let Ok(pid) = u32::try_from(pid) else { return false };
    match command_line(pid) {
        Some(got) if !want.is_empty() && got == want => kill_tree(pid),
        _ => false,
    }
}

/// The command line the process with this number was started with.
#[cfg(target_os = "linux")]
fn command_line(pid: u32) -> Option<Vec<String>> {
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(cmdline.split(|b| *b == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect())
}

/// The command line the process with this number was started with.
#[cfg(not(target_os = "linux"))]
fn command_line(pid: u32) -> Option<Vec<String>> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let pid = Pid::from_u32(pid);
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always));
    let cmd = system.process(pid)?.cmd();
    if cmd.is_empty() {
        return None;
    }
    Some(cmd.iter().map(|p| p.to_string_lossy().into_owned()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Concurrency, OnRestart};

    fn node(kind: Kind, settings: Value) -> Node {
        Node { id: "n".into(), kind, settings: settings.as_object().cloned().unwrap_or_default(), concurrency: Concurrency::Queue, on_restart: OnRestart::Retry }
    }

    fn ins(pairs: &[(&str, V)]) -> Inputs {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
    }

    #[test]
    fn map_picks_fills_or_gives_a_constant() {
        let e = V::untrusted(json!({ "path": "/a.png", "n": 3 }), "app");
        let out = |s: Value| pure(&node(Kind::Map, s), &ins(&[("in", e.clone())]), None).0["out"].clone();
        assert_eq!(out(json!({ "pick": "path" })), V::untrusted(json!("/a.png"), "app"));
        assert_eq!(out(json!({ "template": "#{n} at {path}" })), V::untrusted(json!("#3 at /a.png"), "app"));
        assert_eq!(out(json!({ "value": "hello" })), V::trusted(json!("hello")), "a constant is the writer's");
    }

    #[test]
    fn filter_lets_through_what_passes() {
        let e = |v: Value| V::trusted(v);
        let passes = |s: Value, v: Value| !pure(&node(Kind::Filter, s), &ins(&[("in", e(v))]), None).0.is_empty();
        assert!(passes(json!({ "field": "path", "matches": "*.png" }), json!({ "path": "/x/a.png" })));
        assert!(!passes(json!({ "field": "path", "matches": "*.png" }), json!({ "path": "/x/a.jpg" })));
        assert!(passes(json!({ "above": 2 }), json!(3)));
        assert!(!passes(json!({ "above": 2, "below": 3 }), json!(3)));
        assert!(passes(json!({ "field": "a", "equals": "x" }), json!({ "a": "x" })));
        assert!(!passes(json!({ "field": "a", "not": "x" }), json!({ "a": "x" })));
        assert!(passes(json!({ "field": "a", "exists": false }), json!({})));
    }

    #[test]
    fn fold_and_hold_keep_state() {
        let one = V::trusted(json!(2.5));
        let (out, state) = pure(&node(Kind::Fold, json!({})), &ins(&[("in", one.clone())]), None);
        assert_eq!((out["value"].data.clone(), state.clone().unwrap().data), (json!(1), json!(1)));
        let (_, state) = pure(&node(Kind::Fold, json!({})), &ins(&[("in", one.clone())]), state.as_ref());
        assert_eq!(state.unwrap().data, json!(2));
        let (_, s) = pure(&node(Kind::Fold, json!({ "op": "sum" })), &ins(&[("in", one.clone())]), Some(&V::trusted(json!(1.0))));
        assert_eq!(s.unwrap().data, json!(3.5));
        let bad = V::untrusted(json!("x"), "mail");
        let (_, s) = pure(&node(Kind::Fold, json!({ "op": "collect", "keep": 2 })), &ins(&[("in", bad)]), Some(&V::trusted(json!([1, 2]))));
        assert_eq!(s.unwrap(), V::untrusted(json!([2, "x"]), "mail"));
        let (out, s) = pure(&node(Kind::Hold, json!({})), &ins(&[("in", one.clone())]), None);
        assert_eq!((out["value"].clone(), s), (one.clone(), Some(one)));
        // A count of what anyone could have sent is theirs too.
        let (out, _) = pure(&node(Kind::Fold, json!({})), &ins(&[("in", V::untrusted(json!(1), "mail"))]), None);
        assert_eq!(out["value"].trust, crate::value::Trust::Untrusted("mail".into()));
        // A yes is not kept by a behavior.
        let approved = V { yes: Some(crate::value::Yes { approval: "f/1/ok/0".into(), run: 1 }), ..V::trusted(json!("x")) };
        let (out, s) = pure(&node(Kind::Hold, json!({})), &ins(&[("in", approved.clone())]), None);
        assert!(out["value"].yes.is_none() && s.unwrap().yes.is_none());
        let (out, _) = pure(&node(Kind::Map, json!({ "value": 3 })), &ins(&[("in", approved.clone())]), None);
        assert_eq!(out["out"].yes, approved.yes, "a constant given by the firing a yes started keeps it");
    }

    #[test]
    fn snapshot_and_gate_read_behaviors() {
        let e = V::trusted(json!("press"));
        let b = V::untrusted(json!(7), "setting");
        let (out, _) = pure(&node(Kind::Snapshot, json!({})), &ins(&[("in", e.clone()), ("of", b.clone())]), None);
        assert_eq!(out["out"], b);
        let (out, _) = pure(&node(Kind::Snapshot, json!({ "both": true })), &ins(&[("in", e.clone()), ("of", b.clone())]), None);
        assert_eq!(out["out"], V::untrusted(json!({ "event": "press", "value": 7 }), "setting"));
        assert!(pure(&node(Kind::Gate, json!({})), &ins(&[("in", e.clone()), ("open", V::trusted(json!(false)))]), None).0.is_empty());
        assert_eq!(pure(&node(Kind::Gate, json!({})), &ins(&[("in", e.clone()), ("open", V::trusted(json!(true)))]), None).0["out"], e);
        assert!(pure(&node(Kind::Gate, json!({})), &ins(&[("in", e)]), None).0.is_empty(), "closed until it has a value");
    }

    #[test]
    fn an_event_source_gives_each_field() {
        let out = source(&node(Kind::Event, json!({ "event": "a.b" })), &V::untrusted(json!({ "path": "/x", "n": 1 }), "a.b"));
        assert_eq!(out["path"], V::untrusted(json!("/x"), "a.b"));
        assert_eq!(out["event"].data, json!({ "path": "/x", "n": 1 }));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_runs_with_its_inputs_as_variables_and_is_stopped_at_its_limit() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut pid = 0;
        let n = node(Kind::Program, json!({ "argv": ["sh", "-c", "echo \"$FLOW_NAME $FLOW_GREETING\"; cat; echo oops >&2; exit 3"], "env": { "greeting": "hi" } }));
        let out = run_program(&n, &ins(&[("name", V::trusted(json!("Ada"))), ("stdin", V::trusted(json!("in")))]), &[], &cancel, &mut |s| pid = s.pid);
        assert!(pid > 0);
        assert_eq!(out["stdout"].data, json!("Ada hi\nin"));
        assert_eq!(out["exit"].data, json!(3));
        assert_eq!(out["error"].data, json!("sh ended with 3: oops"));
        assert_eq!(out["lines"].trust, crate::value::Trust::Untrusted("program n".into()));

        let n = node(Kind::Program, json!({ "argv": ["sh", "-c", "sleep 30 & sleep 30"], "timeout": 0.3 }));
        let began = Instant::now();
        let out = run_program(&n, &Inputs::new(), &[], &cancel, &mut |_| {});
        assert!(began.elapsed() < Duration::from_secs(5));
        assert!(out["error"].data.as_str().unwrap().contains("longer than 0.3 seconds"), "{out:?}");

        let n = node(Kind::Program, json!({ "argv": ["printf", "{\"a\": 1}"], "output": "json" }));
        assert_eq!(run_program(&n, &Inputs::new(), &[], &cancel, &mut |_| {})["json"].data, json!({ "a": 1 }));
        let n = node(Kind::Program, json!({ "argv": ["echo"] }));
        assert_eq!(run_program(&n, &ins(&[("args", V::trusted(json!(["a", 2])))]), &[], &cancel, &mut |_| {})["stdout"].data, json!("a 2"));
    }
}
