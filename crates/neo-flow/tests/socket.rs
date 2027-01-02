//! Only the people's own apps answer the runtime's questions: over its
//! socket, a flow's own programs (and anything else) are refused, and
//! they are never given a question's key.

#![cfg(target_os = "linux")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neo_desktop::control::ipc;
use neo_flow::engine::{self, Config, Request};
use neo_flow::graph::Schemas;
use neo_flow::nodes::Apps;
use serde_json::{Map, Value, json};

struct Mail;

impl Apps for Mail {
    fn run(&self, _: &str, _: Map<String, Value>) -> Result<Value, String> {
        Ok(json!(true))
    }
    fn get(&self, _: &str, _: &str) -> Result<Value, String> {
        Err("no".into())
    }
    fn watch(&self, _: &str, _: &mut dyn FnMut(&Value) -> bool) -> Result<(), String> {
        Err("no".into())
    }
    fn schemas(&self) -> Schemas {
        let mut s = Schemas::default();
        s.add(&json!([{ "name": "mail.send", "params": [{ "name": "to", "type": "text", "optional": false }], "result": null, "effect": "outward" }]), &json!([]));
        s
    }
}

/// Asks the runtime's socket from a program called `name`, a copy of
/// python3: started as the runtime's child, or left by a parent that
/// ended at once (so no longer the runtime's child, unless it is kept).
fn ask_from(dir: &std::path::Path, name: &str, orphan: bool, request: &Value) -> Value {
    let python = which("python3").expect("python3");
    let program = dir.join(name);
    if !program.exists() {
        std::fs::copy(&python, &program).unwrap();
    }
    let socket = ipc::socket_path("flow");
    let script = format!(
        "import socket,json,sys\ns=socket.socket(socket.AF_UNIX)\ns.connect({:?})\ns.sendall((json.dumps({})+'\\n').encode())\nf=s.makefile()\nopen({:?},'w').write(f.readline())\n",
        socket.display().to_string(),
        serde_json::to_string(&request.to_string()).unwrap().replace("\\\"", "\"").trim_matches('"'),
        dir.join("said.json").display().to_string()
    );
    let _ = std::fs::remove_file(dir.join("said.json"));
    let code = dir.join("ask.py");
    std::fs::write(&code, script).unwrap();
    if orphan {
        // sh starts it and ends at once.
        std::process::Command::new("sh").arg("-c").arg(format!("{:?} {:?} >/dev/null 2>&1 &", program, code)).status().unwrap();
    } else {
        std::process::Command::new(&program).arg(&code).status().unwrap();
    }
    let began = Instant::now();
    loop {
        if let Ok(t) = std::fs::read_to_string(dir.join("said.json"))
            && let Ok(v) = serde_json::from_str::<Value>(&t)
        {
            return v;
        }
        assert!(began.elapsed() < Duration::from_secs(10), "no answer");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn which(p: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join(p)).find(|f| f.is_file()))
}

#[test]
fn only_the_peoples_apps_are_given_keys_and_answer() {
    if which("python3").is_none() {
        eprintln!("no python3: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: this test program's only test.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", dir.path().join("run")) };
    std::fs::create_dir_all(dir.path().join("flows")).unwrap();
    std::fs::write(dir.path().join("flows/f.flow.toml"), "name = \"x\"\n[[node]]\nid = \"go\"\nkind = \"manual\"\n[[node]]\nid = \"send\"\nkind = \"command\"\ncommand = \"mail.send\"\nargs = { to = \"a@example.com\" }\n[[wire]]\nfrom = \"go.out\"\nto = \"send.trigger\"\n").unwrap();
    let socket = neo_flow::daemon::Socket::new();
    let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let mut cfg = Config::new(dir.path().join("flows"), dir.path().join("data"), Arc::new(Mail), socket.emitter());
    cfg.secrets = Arc::new(neo_flow::secrets::InMemory::default());
    let _ = events;
    let (tx, _) = engine::spawn(cfg);
    socket.start(tx.clone());
    engine::ask(&tx, Request::Enable { name: "f".into(), params: Map::new() }).unwrap();
    engine::ask(&tx, Request::Grant { name: "f".into(), keys: None, by: None }).unwrap();
    engine::ask(&tx, Request::Start { name: "f".into(), input: json!({}) }).unwrap();
    let began = Instant::now();
    while engine::ask(&tx, Request::Approvals).unwrap().as_array().unwrap().is_empty() {
        assert!(began.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    let id = engine::ask(&tx, Request::Approvals).unwrap()[0]["id"].as_str().unwrap().to_owned();
    let key = engine::ask(&tx, Request::ApprovalsWithKeys).unwrap()[0]["key"].as_str().unwrap().to_owned();
    let answer = |key: &str| json!({ "run": "flow.answer", "args": { "id": id, "answer": "allow", "key": key } });
    let approvals = json!({ "run": "flow.approvals" });

    // Not one of the people's apps: no keys, no answer, no grant.
    let listed = ipc::ask("flow", &approvals).unwrap();
    assert!(listed[0].get("key").is_none(), "{listed}");
    assert!(ipc::ask("flow", &answer(&key)).unwrap_err().contains("answer and grant in NeoShell"));
    assert!(ipc::ask("flow", &json!({ "run": "flow.grant", "args": { "name": "f" } })).unwrap_err().contains("NeoShell"));

    // A program the runtime started, even called neo-shell: refused.
    let said = ask_from(dir.path(), "neo-shell", false, &approvals);
    assert!(said["ok"][0].get("key").is_none(), "{said}");
    let said = ask_from(dir.path(), "neo-shell", false, &answer(&key));
    assert!(said["error"].as_str().unwrap().contains("started by a flow"), "{said}");

    // One that left its parent behind, with the runtime keeping what it
    // starts as its own (as neo-flow does): still refused.
    neo_flow::peer::keep_descendants();
    let said = ask_from(dir.path(), "neo-shell", true, &answer(&key));
    assert!(said["error"].as_str().unwrap().contains("started by a flow"), "{said}");

    // NeoShell, started by the person (here: not the runtime's, as the
    // runtime no longer keeps what leaves its parent): given the key, and
    // its answer goes through with who it was, as the system says.
    // SAFETY: undoes the flag on this process.
    unsafe { libc_prctl_off() };
    let said = ask_from(dir.path(), "neo-shell", true, &approvals);
    assert_eq!(said["ok"][0]["key"], json!(key), "{said}");
    let said = ask_from(dir.path(), "neo-shell", true, &answer("not-the-key"));
    assert!(said["error"].as_str().unwrap().contains("not"), "{said}");
    let said = ask_from(dir.path(), "neo-shell", true, &answer(&key));
    assert!(said["ok"]["by"].as_str().unwrap().contains("via neo-shell (process"), "{said}");
}

unsafe fn libc_prctl_off() {
    unsafe extern "C" {
        fn prctl(option: i32, ...) -> i32;
    }
    // PR_SET_CHILD_SUBREAPER = 36.
    unsafe { prctl(36, 0, 0, 0, 0) };
}
