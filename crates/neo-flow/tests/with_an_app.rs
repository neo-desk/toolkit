//! A flow driving a real app over its socket: an app's event starts a run,
//! its typed query answers, and a program gets the answer.

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neo_desktop::control::{Commands, Control, Effect, Reply};
use neo_flow::apps::IpcApps;
use neo_flow::engine::{self, Config, Request};
use serde_json::{Map, json};

#[derive(Clone, Debug, PartialEq)]
enum Msg {
    Measure(String, Reply),
}

#[test]
fn an_apps_event_runs_its_query_and_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("run");
    std::fs::create_dir_all(&runtime).unwrap();
    // SAFETY: this test binary has this one test, so nothing reads it at once.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime) };

    // The app: a query that measures a path, and an event that says one was saved.
    let commands = Commands::new("neo-fake", "fake").query("measure", "path: path", "{size: integer}", "How long PATH's name is.", |a, r| Ok(Msg::Measure(a.text(0)?, r))).effect(Effect::Read).event(
        "saved",
        "path: path",
        "Something was saved.",
    );
    let mut app = Control::with_shape(commands, Default::default());
    let (to_app, from_net) = channel();
    let to_app = Mutex::new(to_app);
    app.start_with(Arc::new(move |m| to_app.lock().unwrap().send(m).is_ok()), true);
    std::thread::spawn(move || {
        for Msg::Measure(path, reply) in from_net {
            reply.send(json!({ "size": path.len() }));
        }
    });

    let flows = dir.path().join("flows");
    std::fs::create_dir_all(&flows).unwrap();
    let out = dir.path().join("sizes.txt");
    std::fs::write(
        flows.join("sizes.flow.toml"),
        format!(
            r#"
name = "Note sizes"
[params]
file = {{ type = "path", default = "{}" }}

[[node]]
id = "saved"
kind = "event"
event = "fake.saved"

[[node]]
id = "measure"
kind = "command"
command = "fake.measure"

[[node]]
id = "size"
kind = "map"
pick = "size"

[[node]]
id = "note"
kind = "program"
argv = ["sh", "-c", "echo \"$FLOW_SIZE\" >> \"$FLOW_FILE\""]
env = {{ file = "$file" }}

[[wire]]
from = "saved.path"
to = "measure.path"

[[wire]]
from = "measure.result"
to = "size.in"

[[wire]]
from = "size.out"
to = "note.size"
"#,
            out.display()
        ),
    )
    .unwrap();

    let data = dir.path().join("data");
    let (tx, handle) = engine::spawn(Config::new(flows.clone(), data.clone(), Arc::new(IpcApps { cache: data.join(".schemas") }), Box::new(|_, _| {})));
    // Checked against the app's own types: a wire of the wrong type is refused.
    let bad = flows.join("bad.flow.toml");
    std::fs::write(
        &bad,
        "[[node]]\nid = \"s\"\nkind = \"event\"\nevent = \"fake.saved\"\n[[node]]\nid = \"m\"\nkind = \"command\"\ncommand = \"fake.measure\"\n[[wire]]\nfrom = \"s.path\"\nto = \"m.size\"\n",
    )
    .unwrap();
    let checked = engine::ask(&tx, Request::Check { path: bad }).unwrap();
    assert_eq!(checked["problems"], json!(["wire from s.path to m.size: m has no input size (it has trigger, path)"]));

    engine::ask(&tx, Request::Enable { name: "sizes".into(), params: Map::new() }).unwrap();
    engine::ask(&tx, Request::Grant { name: "sizes".into(), keys: None, by: Some("a test".into()) }).unwrap();
    // Give the watch a moment to connect.
    std::thread::sleep(Duration::from_millis(300));
    app.emit("saved", json!({ "path": "/tmp/abc.png" }));
    app.emit("saved", json!({ "path": "/x" }));
    let began = Instant::now();
    while std::fs::read_to_string(&out).unwrap_or_default().lines().count() < 2 {
        assert!(began.elapsed() < Duration::from_secs(10), "the flow did not note both sizes");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "12\n2\n");
    let log = engine::ask(&tx, Request::Log { name: "sizes".into(), run: Some(1) }).unwrap();
    assert_eq!(log["trigger"], json!("saved"));
    assert_eq!(log["tasks"][0]["result"]["result"]["value"], json!({ "size": 12 }));
    assert_eq!(log["tasks"][0]["result"]["result"]["trust"], json!({ "untrusted": "fake.measure" }));
    tx.send(engine::Input::Quit).unwrap();
    handle.join().unwrap();
}
