//! The apps as the runtime reaches them: their sockets.

use std::path::PathBuf;

use neo_desktop::control::ipc;
use serde_json::{Map, Value, json};

use crate::graph::Schemas;
use crate::nodes::Apps;

/// Each running app's socket. What apps say they take and give is kept in
/// `cache`, one file an app, so that a flow can be checked while an app it
/// uses is not running.
pub struct IpcApps {
    pub cache: PathBuf,
}

/// `code` from `code.open`.
fn prefix(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

impl Apps for IpcApps {
    fn run(&self, command: &str, args: Map<String, Value>) -> Result<Value, String> {
        let mut req = json!({ "run": command });
        if !args.is_empty() {
            req["args"] = Value::Object(args);
        }
        ipc::ask(prefix(command), &req)
    }

    fn get(&self, app: &str, setting: &str) -> Result<Value, String> {
        ipc::ask(app, &json!({ "get": setting, "known": {} }))
    }

    fn watch(&self, app: &str, each: &mut dyn FnMut(&Value) -> bool) -> Result<(), String> {
        ipc::watch(app, &[], |e| each(e))
    }

    fn schemas(&self) -> Schemas {
        let mut s = Schemas::default();
        let _ = std::fs::create_dir_all(&self.cache);
        let running = ipc::running();
        for app in running.iter().filter(|a| a.as_str() != "flow") {
            if let (Ok(c), Ok(e)) = (ipc::ask(app, &json!({ "list": "commands" })), ipc::ask(app, &json!({ "list": "events" }))) {
                let _ = std::fs::write(self.cache.join(format!("{app}.json")), json!({ "commands": c, "events": e }).to_string());
            }
        }
        for f in std::fs::read_dir(&self.cache).into_iter().flatten().flatten() {
            if let Ok(v) = std::fs::read_to_string(f.path()).map(|t| serde_json::from_str::<Value>(&t).unwrap_or(Value::Null)) {
                s.add(&v["commands"], &v["events"]);
            }
        }
        s
    }
}
