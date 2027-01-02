//! The runtime is killed in the middle of a run and started again: what
//! had been done is not done again, what was under way is run again, and
//! the program it had left running is stopped first.

use std::process::{Child, Command};
use std::time::{Duration, Instant};

use neo_desktop::control::ipc;
use serde_json::{Value, json};

fn start(dir: &std::path::Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_neo-flow"))
        .env("NEO_CONFIG_DIR", dir.join("config"))
        .env("NEO_DATA_DIR", dir.join("data"))
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .stderr(std::fs::File::create(dir.join(format!("neo-flow-{}.log", Instant::now().elapsed().as_nanos()))).unwrap())
        .spawn()
        .unwrap()
}

fn ask(command: &str, args: Value) -> Result<Value, String> {
    ipc::ask("flow", &json!({ "run": format!("flow.{command}"), "args": args }))
}

fn until(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(secs), "waited too long for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_run_survives_the_runtime_being_killed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::create_dir_all(d.join("run")).unwrap();
    std::fs::create_dir_all(d.join("config/flows")).unwrap();
    // SAFETY: this test binary has this one test.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", d.join("run")) };
    let out = d.join("out.txt");
    std::fs::write(
        d.join("config/flows/steps.flow.toml"),
        format!(
            r#"
name = "Two steps"
[params]
file = {{ type = "path", default = "{}" }}
[[node]]
id = "go"
kind = "manual"
[[node]]
id = "a"
kind = "program"
argv = ["sh", "-c", "echo A >> \"$FLOW_FILE\""]
env = {{ file = "$file" }}
[[node]]
id = "b"
kind = "program"
argv = ["sh", "-c", "sleep 3; echo B >> \"$FLOW_FILE\""]
env = {{ file = "$file" }}
[[wire]]
from = "go.out"
to = "a.trigger"
[[wire]]
from = "a.done"
to = "b.trigger"
"#,
            out.display()
        ),
    )
    .unwrap();

    // Granted as the person would in the editor (only the people's apps
    // grant over the socket).
    let text = std::fs::read_to_string(d.join("config/flows/steps.flow.toml")).unwrap();
    let tpl = neo_flow::graph::read(&text, &serde_json::Map::new(), &neo_flow::graph::NoCatalog).unwrap();
    let needs = neo_flow::grants::needs(&tpl, &neo_flow::graph::NoCatalog);
    neo_flow::grants::grant(&needs, None, "a test").unwrap().save(&d.join("data/flows/steps")).unwrap();
    let mut first = start(d);
    until("neo-flow to listen", 10, || ask("list", json!({})).is_ok());
    ask("enable", json!({ "name": "steps" })).unwrap();
    assert!(ask("grant", json!({ "name": "steps" })).unwrap_err().contains("NeoShell"), "not from a test program");
    let run = ask("start", json!({ "name": "steps" })).unwrap()["runs"][0].as_i64().unwrap();
    until("b to be under way", 10, || ask("status", json!({ "name": "steps" })).is_ok_and(|s| s["tasks"].as_array().is_some_and(|t| t.iter().any(|t| t["node"] == "b"))));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "A\n");
    // Killed, as by a crash: nothing is tidied up, and b's sleep goes on.
    first.kill().unwrap();
    first.wait().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let mut second = start(d);
    until("the resumed run to end", 20, || ask("status", json!({ "name": "steps" })).is_ok_and(|s| s["going"].as_array().is_some_and(Vec::is_empty)));
    // Long enough for the first b's sleep to have ended, had it not been stopped.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "A\nB\n", "a ran once, b's first try was stopped and its second ran");
    let log = ask("log", json!({ "name": "steps", "run": run })).unwrap();
    assert_eq!(log["state"], json!("done"));
    let tasks = log["tasks"].as_array().unwrap();
    let attempt = |node: &str| tasks.iter().find(|t| t["node"] == node).map(|t| t["attempt"].clone());
    assert_eq!((attempt("a"), attempt("b")), (Some(json!(1)), Some(json!(2))));
    second.kill().unwrap();
    second.wait().unwrap();
}
