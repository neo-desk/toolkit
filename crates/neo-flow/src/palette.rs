//! What kinds of node there are, for an editor's palette and inspector:
//! each kind's name, what it is for, the settings it takes (with their
//! types, so a field can be made for each) and its ports. Apps' own
//! commands and events are not here: they come from the apps.

use serde_json::{Map, Value, json};

use crate::graph::{self, Catalog, Concurrency, Kind, Node, OnRestart, Ports};

/// Where a kind goes in the palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// An app's event, command or setting, for an app that is not running.
    Apps,
    /// What starts a run by hand.
    Sources,
    /// The combinators, one per FRP combinator.
    Logic,
    Programs,
    Timers,
    /// Models in a loop, and the memory they keep.
    Agents,
    /// What asks a person.
    Approvals,
}

impl Group {
    pub fn word(self) -> &'static str {
        match self {
            Group::Apps => "Apps",
            Group::Sources => "Sources",
            Group::Logic => "Logic",
            Group::Programs => "Programs",
            Group::Timers => "Timers",
            Group::Agents => "Agents",
            Group::Approvals => "Approvals",
        }
    }
}

/// One setting a kind of node takes.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingInfo {
    pub key: &'static str,
    /// Its type, as `neo list` writes types: `text`, `number`, `bool`,
    /// `list text`, `json`, or the words it may be, `count|sum|collect|last`.
    pub ty: &'static str,
    pub help: &'static str,
    /// Whether a node of this kind must have it (or, for kinds that need
    /// one of several, whether it is one of them: see [`KindInfo::one_of`]).
    pub required: bool,
    /// What a new node is given, so that it is whole as soon as it is made.
    pub default: Option<Value>,
}

/// A kind of node.
#[derive(Clone, Debug, PartialEq)]
pub struct KindInfo {
    /// As templates write it: `map`.
    pub word: &'static str,
    pub kind: Kind,
    pub title: &'static str,
    pub group: Group,
    pub help: &'static str,
    pub settings: Vec<SettingInfo>,
    /// Settings of which a node needs one (a filter's tests, a map's ways).
    pub one_of: &'static [&'static str],
}

fn s(key: &'static str, ty: &'static str, help: &'static str) -> SettingInfo {
    SettingInfo { key, ty, help, required: false, default: None }
}

fn needed(key: &'static str, ty: &'static str, help: &'static str, default: Value) -> SettingInfo {
    SettingInfo { key, ty, help, required: true, default: Some(default) }
}

impl KindInfo {
    /// What a new node of this kind has: its settings' defaults.
    pub fn defaults(&self) -> Map<String, Value> {
        self.settings.iter().filter_map(|s| s.default.clone().map(|d| (s.key.to_owned(), d))).collect()
    }

    pub fn setting(&self, key: &str) -> Option<&SettingInfo> {
        self.settings.iter().find(|s| s.key == key)
    }

    /// Its ports, for a node of this kind with `settings`.
    pub fn ports(&self, id: &str, settings: &Map<String, Value>, catalog: &dyn Catalog) -> Ports {
        graph::ports(&Node { id: id.to_owned(), kind: self.kind, settings: settings.clone(), concurrency: Concurrency::Queue, on_restart: OnRestart::Retry }, catalog)
    }

    pub fn to_json(&self) -> Value {
        let ports = self.ports("x", &self.defaults(), &graph::NoCatalog);
        let port = |p: &graph::Port| json!({ "name": p.name, "type": p.ty.describe(), "kind": p.flow.name() });
        json!({
            "kind": self.word,
            "title": self.title,
            "group": self.group.word(),
            "help": self.help,
            "settings": self.settings.iter().map(|s| json!({ "key": s.key, "type": s.ty, "help": s.help, "required": s.required, "default": s.default })).collect::<Vec<_>>(),
            "one_of": self.one_of,
            "ins": ports.ins.iter().map(port).collect::<Vec<_>>(),
            "outs": ports.outs.iter().map(port).collect::<Vec<_>>(),
        })
    }
}

/// How a command or program goes with runs that come while it is busy,
/// and after a runtime that stopped while it ran.
fn task_settings() -> [SettingInfo; 2] {
    [
        s("concurrency", "queue|drop|latest", "While it is busy, a new run waits its turn (queue), is dropped, or stops the one running (latest)."),
        s("on-restart", "retry|fail", "Left half done by a runtime that stopped: run it again, or fail."),
    ]
}

/// Every kind of node, in the order a palette shows them.
pub fn kinds() -> Vec<KindInfo> {
    let mut command = vec![
        needed("command", "text", "The app's command, as app.name: files.rename.", json!("")),
        s("args", "json", "Arguments that stay the same each time, by name, as a table: { name = \"x\" }."),
    ];
    command.extend(task_settings());
    let mut program = vec![
        needed("argv", "list text", "The program and its arguments, one to a line. Inputs come as FLOW_<NAME> in its environment.", json!(["sh", "-c", "echo \"$FLOW_IN\""])),
        s("cwd", "path", "The folder it runs in."),
        s("env", "json", "More environment, as a table: { NAME = \"value\" }."),
        s("timeout", "number", "Seconds it may take before it is stopped, with what it started."),
        s("output", "lines|json", "How to read what it prints: lines, or JSON on the json port."),
    ];
    program.extend(task_settings());
    command.push(s("ask", "each time", "Ask you before each run, showing exactly what it will do."));
    command.push(s("targets", "list text", "More of its arguments that say who or what it reaches, so that one from somewhere untrusted always asks you."));
    let agent = vec![
        SettingInfo { default: Some(json!("claude-code")), ..needed("backend", "claude-code|anthropic", "What runs the model: Claude Code on this computer, or the Anthropic API with a key kept in the keychain.", json!("claude-code")) },
        s("model", "text", "The model: an alias such as sonnet for Claude Code, or a model's name such as claude-opus-5-6 for the API."),
        s("system", "text", "What the agent is for, and how it should work: its system prompt."),
        s("prompt", "text", "What it is asked, with the inputs put in: \"Sum up this page: {prompt}\". Without it, the prompt input is asked as it is."),
        s("turns", "integer", "The most turns it may take in one run."),
        s("secret", "text", "For the API: the keychain item with its key (anthropic)."),
        s("on-restart", "retry|fail", "Left half done by a runtime that stopped: run it again (tools it already used are not used again), or fail."),
    ];
    let approval = vec![
        SettingInfo { default: Some(json!("Go on?")), ..needed("question", "text", "What you are asked, with the value's fields put in: \"Send this to {to}?\"", json!("Go on?")) },
        SettingInfo { default: Some(json!(["allow", "deny"])), ..s("answers", "list text", "The answers, one output each.") },
        SettingInfo { default: Some(json!(["allow"])), ..s("yes", "list text", "The answers that mean yes: only their outputs let an outward command after them run without asking again.") },
        s("fields", "json", "What else you can fill in when you answer, as a table of name = type: { note = \"text?\" }."),
        SettingInfo { default: Some(json!(3600)), ..s("timeout", "number", "Seconds to wait for an answer before going down timeout.") },
    ];
    vec![
        KindInfo { word: "event", kind: Kind::Event, title: "App event", group: Group::Apps, help: "Something that happened in an app, as a source: each time starts a run.", settings: vec![needed("event", "text", "The app's event, as app.name: recorder.screenshot-saved.", json!(""))], one_of: &[] },
        KindInfo { word: "command", kind: Kind::Command, title: "App command", group: Group::Apps, help: "Runs an app's command once its inputs have come.", settings: command, one_of: &[] },
        KindInfo { word: "setting", kind: Kind::Setting, title: "App setting", group: Group::Apps, help: "An app's setting, as a value at every moment.", settings: vec![needed("app", "text", "The app: code.", json!("")), needed("setting", "text", "The setting: editor.tabSize.", json!(""))], one_of: &[] },
        KindInfo { word: "manual", kind: Kind::Manual, title: "Run by hand", group: Group::Sources, help: "Starts a run when Run is pressed, or `neo flow start`, with what it was given.", settings: vec![], one_of: &[] },
        KindInfo { word: "timer", kind: Kind::Timer, title: "Timer", group: Group::Timers, help: "A tick every so many seconds, or each day at a time.", settings: vec![SettingInfo { default: Some(json!(60)), ..s("every", "number", "Seconds between ticks, 0.1 or more.") }, s("at", "text", "Instead, a time each day: \"07:30\".")], one_of: &["every", "at"] },
        KindInfo { word: "map", kind: Kind::Map, title: "Map", group: Group::Logic, help: "Makes each thing that comes into something else.", settings: vec![s("pick", "text", "A field of it: path, or size.w."), SettingInfo { default: Some(json!("{}")), ..s("template", "text", "Text with its fields put in: \"shot-{bytes}\". {} is the whole of it.") }, s("value", "json", "The same thing each time.")], one_of: &["pick", "template", "value"] },
        KindInfo { word: "filter", kind: Kind::Filter, title: "Filter", group: Group::Logic, help: "Lets through only what passes its tests.", settings: vec![s("field", "text", "The field tested, or the whole of it."), s("equals", "json", "Passes if it is this."), s("not", "json", "Passes if it is not this."), s("matches", "text", "Passes if its text matches this pattern: *.png."), s("above", "number", "Passes if it is a number above this."), s("below", "number", "Passes if it is a number below this."), SettingInfo { default: Some(json!(true)), ..s("exists", "bool", "Passes if it is there (true) or not (false).") }], one_of: &["equals", "not", "matches", "above", "below", "exists"] },
        KindInfo { word: "merge", kind: Kind::Merge, title: "Merge", group: Group::Logic, help: "Whatever comes into any of its inputs, out of one.", settings: vec![], one_of: &[] },
        KindInfo { word: "fold", kind: Kind::Fold, title: "Fold", group: Group::Logic, help: "Keeps a value across runs, changed by each thing that comes: a count, a sum, the latest few.", settings: vec![SettingInfo { default: Some(json!("count")), ..s("op", "count|sum|collect|last", "What it keeps.") }, s("field", "text", "The field it adds up or collects, or the whole of it."), s("init", "json", "What it starts at."), s("keep", "integer", "How many it collects, the newest.")], one_of: &[] },
        KindInfo { word: "hold", kind: Kind::Hold, title: "Hold", group: Group::Logic, help: "Keeps the latest thing that came, as a value at every moment.", settings: vec![], one_of: &[] },
        KindInfo { word: "snapshot", kind: Kind::Snapshot, title: "Snapshot", group: Group::Logic, help: "When something comes in, reads a value at that moment.", settings: vec![s("both", "bool", "Gives what came and the value together."), s("init", "json", "The value before there is one.")], one_of: &[] },
        KindInfo { word: "gate", kind: Kind::Gate, title: "Gate", group: Group::Logic, help: "Lets things through only while open is true.", settings: vec![], one_of: &[] },
        KindInfo { word: "delay", kind: Kind::Delay, title: "Delay", group: Group::Logic, help: "Lets each thing through so many seconds later.", settings: vec![needed("seconds", "number", "How long.", json!(1))], one_of: &[] },
        KindInfo { word: "debounce", kind: Kind::Debounce, title: "Debounce", group: Group::Logic, help: "Lets through the last of a burst, once it has been quiet so many seconds.", settings: vec![needed("seconds", "number", "How quiet.", json!(1))], one_of: &[] },
        KindInfo { word: "program", kind: Kind::Program, title: "Program", group: Group::Programs, help: "Runs a program with what came in, and gives what it printed.", settings: program, one_of: &[] },
        KindInfo { word: "agent", kind: Kind::Agent, title: "Agent", group: Group::Agents, help: "A model working in a loop. It can use only the commands and programs wired into its tools, inside what the flow was granted; anything that sends or deletes waits for you.", settings: agent, one_of: &[] },
        KindInfo { word: "memory", kind: Kind::Memory, title: "Memory", group: Group::Agents, help: "Named blocks of text kept between runs, which the agents it is wired to can read and change.", settings: vec![SettingInfo { default: Some(json!({ "notes": "" })), ..s("blocks", "json", "The blocks and what each starts as: { notes = \"\" }.") }], one_of: &[] },
        KindInfo { word: "approval", kind: Kind::Approval, title: "Approval", group: Group::Approvals, help: "Asks you, in Neo Flow and as a notification, and goes on down the output of your answer, or timeout.", settings: approval, one_of: &[] },
    ]
}

/// The kind a template's word names: `every` is a timer.
pub fn kind(word: &str) -> Option<KindInfo> {
    let word = if word == "every" { "timer" } else { word };
    kinds().into_iter().find(|k| k.word == word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_describes_every_kind() {
        let words: Vec<&str> = kinds().iter().map(|k| k.word).collect();
        for w in ["event", "command", "setting", "program", "timer", "manual", "map", "filter", "merge", "fold", "hold", "snapshot", "gate", "delay", "debounce"] {
            assert!(words.contains(&w), "{w} is missing");
        }
        assert_eq!(kind("every").unwrap().word, "timer");
        let map = kind("map").unwrap();
        assert!(["pick", "template", "value"].iter().all(|k| map.setting(k).is_some()));
        let snap = kind("snapshot").unwrap().ports("s", &Map::new(), &graph::NoCatalog);
        assert_eq!(snap.ins.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["in", "of"]);
        assert_eq!(snap.ins[1].flow, graph::Flow::Behavior);
        assert_eq!(kind("program").unwrap().setting("concurrency").unwrap().ty, "queue|drop|latest");
        assert_eq!(kind("fold").unwrap().to_json()["outs"][0], json!({ "name": "value", "type": "a whole number", "kind": "behavior" }));
        let agent = kind("agent").unwrap().to_json();
        assert_eq!((agent["group"].clone(), agent["ins"][3].clone()), (json!("Agents"), json!({ "name": "tools", "type": "any value", "kind": "slot" })));
        assert_eq!(kind("approval").unwrap().to_json()["group"], json!("Approvals"));
        assert_eq!(kind("memory").unwrap().to_json()["outs"][0]["kind"], json!("slot"));
        assert_eq!(kind("command").unwrap().to_json()["outs"][2]["name"], json!("tool"));
    }

    #[test]
    fn a_new_node_of_any_kind_but_an_apps_is_whole() {
        for k in kinds().iter().filter(|k| k.group != Group::Apps) {
            let mut text = "[[node]]\nid = \"go\"\nkind = \"manual\"\n".to_owned();
            if k.word != "manual" {
                let mut table = toml_edit::Table::new();
                table["id"] = toml_edit::value("n");
                table["kind"] = toml_edit::value(k.word);
                for (key, v) in k.defaults() {
                    table[&key] = crate::draft::toml_item(&v);
                }
                text.push_str(&format!("[[node]]\n{table}"));
            }
            // Whole, but for the inputs it can't go without (a snapshot's, a gate's).
            if let Err(p) = graph::read(&text, &Map::new(), &graph::NoCatalog) {
                assert!(p.iter().all(|p| p.ends_with("is not wired")), "{}: {p:?}", k.word);
            }
        }
    }
}
