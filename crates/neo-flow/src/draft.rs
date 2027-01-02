//! A template as an editor changes it: its nodes, wires and where each
//! node stands, read from a `.flow.toml` without checking it, and written
//! back into the same file in place, so that what the editor does not
//! change (comments, `[params]`, `[needs]`, `[limits]`, how things are
//! written) stays as it was.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table};

use crate::graph::{self, Catalog, PortRef, Template};

/// A node as written: its id, its kind's word and everything else in its
/// table (`concurrency` and `on-restart` too).
#[derive(Clone, Debug, PartialEq)]
pub struct DraftNode {
    pub id: String,
    pub kind: String,
    pub settings: Map<String, Value>,
}

/// One wire: an output to one input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftWire {
    pub from: PortRef,
    pub to: PortRef,
}

/// A template being edited.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    /// What people call it: `name` in the file.
    pub title: String,
    pub nodes: Vec<DraftNode>,
    pub wires: Vec<DraftWire>,
    /// Where each node's top left corner stands on the canvas: `[layout]`.
    pub layout: BTreeMap<String, (f64, f64)>,
}

impl Draft {
    /// Reads a template's nodes, wires and layout, without checking them.
    pub fn parse(text: &str) -> Result<Draft, String> {
        let doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| format!("not TOML: {}", e.to_string().trim()))?;
        let root = graph::to_json(doc.as_item());
        let mut d = Draft { title: root.get("name").and_then(Value::as_str).unwrap_or("").to_owned(), ..Draft::default() };
        for n in root.get("node").and_then(Value::as_array).into_iter().flatten() {
            let Some(t) = n.as_object() else { continue };
            let id = t.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let kind = t.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
            let settings = t.iter().filter(|(k, _)| !matches!(k.as_str(), "id" | "kind")).map(|(k, v)| (k.clone(), v.clone())).collect();
            d.nodes.push(DraftNode { id, kind, settings });
        }
        for w in root.get("wire").and_then(Value::as_array).into_iter().flatten() {
            let Some(from) = w.get("from").and_then(Value::as_str).and_then(|f| PortRef::parse(f).ok()) else { continue };
            let to: Vec<&str> = match w.get("to") {
                Some(Value::String(s)) => vec![s.as_str()],
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
                _ => vec![],
            };
            for t in to.into_iter().filter_map(|t| PortRef::parse(t).ok()) {
                d.wires.push(DraftWire { from: from.clone(), to: t });
            }
        }
        if let Some(Value::Object(layout)) = root.get("layout") {
            for (id, at) in layout {
                if let (Some(x), Some(y)) = (at.get(0).and_then(Value::as_f64), at.get(1).and_then(Value::as_f64)) {
                    d.layout.insert(id.clone(), (x, y));
                }
            }
        }
        Ok(d)
    }

    pub fn node(&self, id: &str) -> Option<&DraftNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut DraftNode> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// An id like `base` that no node has yet: `base`, else `base-2`, `base-3`…
    pub fn fresh_id(&self, base: &str) -> String {
        let mut base: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '-' }).collect();
        base = base.trim_matches('-').to_owned();
        if base.is_empty() {
            base = "node".into();
        }
        if self.node(&base).is_none() {
            return base;
        }
        (2..).map(|i| format!("{base}-{i}")).find(|id| self.node(id).is_none()).unwrap_or(base)
    }

    /// Adds a node standing at `at`, with an id made from `base`; says which.
    pub fn add(&mut self, base: &str, kind: &str, settings: Map<String, Value>, at: (f64, f64)) -> String {
        let id = self.fresh_id(base);
        self.nodes.push(DraftNode { id: id.clone(), kind: kind.to_owned(), settings });
        self.layout.insert(id.clone(), at);
        id
    }

    /// Takes a node away, with its wires and where it stood.
    pub fn remove(&mut self, id: &str) {
        self.nodes.retain(|n| n.id != id);
        self.wires.retain(|w| w.from.node != id && w.to.node != id);
        self.layout.remove(id);
    }

    /// Wires `from` to `to`, in place of whatever fed `to` before: an
    /// input is fed by one output.
    pub fn connect(&mut self, from: PortRef, to: PortRef) {
        self.wires.retain(|w| w.to != to);
        self.wires.push(DraftWire { from, to });
    }

    /// Reads it as the runtime would, and says what is wrong in it.
    pub fn check(&self, catalog: &dyn Catalog) -> Result<Template, Vec<String>> {
        graph::read(&self.write(None), &Map::new(), catalog)
    }

    /// The template as TOML: written into `existing` (the file as it was)
    /// in place, keeping what the draft does not hold, or fresh.
    pub fn write(&self, existing: Option<&str>) -> String {
        let mut doc: DocumentMut = existing.and_then(|t| t.parse().ok()).unwrap_or_default();
        let fresh = doc.as_table().is_empty();
        if fresh || doc.get("name").is_some() || !self.title.is_empty() {
            set(doc.as_table_mut(), "name", Value::String(self.title.clone()));
        }
        if doc.get("version").is_none() {
            set(doc.as_table_mut(), "version", Value::from(graph::VERSION));
        }
        // Everything else keeps its place; nodes, wires and the layout come after it.
        let after = doc.as_table().iter().filter(|(k, _)| !matches!(*k, "node" | "wire" | "layout")).filter_map(|(_, v)| v.as_table().and_then(Table::position)).max().map_or(0, |p| p + 1);
        let mut at = after;
        let mut place = |t: &mut Table| {
            t.set_position(at);
            at += 1;
        };

        let old_nodes: Vec<Table> = doc.get("node").and_then(Item::as_array_of_tables).map(|a| a.iter().cloned().collect()).unwrap_or_default();
        let mut nodes = ArrayOfTables::new();
        for n in &self.nodes {
            let mut t = old_nodes.iter().find(|t| t.get("id").and_then(Item::as_str) == Some(n.id.as_str())).cloned().unwrap_or_default();
            set(&mut t, "id", Value::String(n.id.clone()));
            set(&mut t, "kind", Value::String(n.kind.clone()));
            let gone: Vec<String> = t.iter().map(|(k, _)| k.to_owned()).filter(|k| k != "id" && k != "kind" && !n.settings.contains_key(k)).collect();
            for k in gone {
                t.remove(&k);
            }
            for (k, v) in &n.settings {
                set(&mut t, k, v.clone());
            }
            place(&mut t);
            nodes.push(t);
        }
        doc.remove("node");
        if !nodes.is_empty() {
            doc.insert("node", Item::ArrayOfTables(nodes));
        }

        // One [[wire]] for each output, to every input it feeds.
        let mut grouped: Vec<(String, Vec<String>)> = vec![];
        for w in &self.wires {
            let from = w.from.to_string();
            match grouped.iter_mut().find(|(f, _)| *f == from) {
                Some((_, to)) => to.push(w.to.to_string()),
                None => grouped.push((from, vec![w.to.to_string()])),
            }
        }
        let old_wires: Vec<Table> = doc.get("wire").and_then(Item::as_array_of_tables).map(|a| a.iter().cloned().collect()).unwrap_or_default();
        let mut wires = ArrayOfTables::new();
        for (from, to) in grouped {
            let mut t = old_wires.iter().find(|t| t.get("from").and_then(Item::as_str) == Some(from.as_str())).cloned().unwrap_or_default();
            set(&mut t, "from", Value::String(from));
            let old_was_list = t.get("to").is_some_and(|v| v.as_array().is_some());
            let to = if to.len() == 1 && !old_was_list { Value::String(to[0].clone()) } else { Value::from(to) };
            set(&mut t, "to", to);
            place(&mut t);
            wires.push(t);
        }
        doc.remove("wire");
        if !wires.is_empty() {
            doc.insert("wire", Item::ArrayOfTables(wires));
        }

        // Where each node stands: the editor's, kept apart from what runs.
        let mut layout = doc.get("layout").and_then(Item::as_table).cloned().unwrap_or_default();
        let gone: Vec<String> = layout.iter().map(|(k, _)| k.to_owned()).filter(|k| !self.layout.contains_key(k) || self.node(k).is_none()).collect();
        for k in gone {
            layout.remove(&k);
        }
        for (id, (x, y)) in &self.layout {
            if self.node(id).is_some() {
                let num = |v: f64| if v.fract() == 0.0 && v.abs() < 1e15 { Value::from(v as i64) } else { Value::from(v) };
                set(&mut layout, id, Value::Array(vec![num(*x), num(*y)]));
            }
        }
        doc.remove("layout");
        if !layout.is_empty() {
            place(&mut layout);
            doc.insert("layout", Item::Table(layout));
        }
        doc.to_string()
    }
}

/// Sets `key` in `table` to `v`, keeping how it was written (its comment,
/// its spacing) if it was there, and leaving it alone if it is the same.
fn set(table: &mut Table, key: &str, v: Value) {
    if let Some(old) = table.get(key)
        && graph::to_json(old) == v
    {
        return;
    }
    let mut item = toml_item(&v);
    if item.is_none() {
        table.remove(key);
        return;
    }
    if let (Some(old), Some(new)) = (table.get(key).and_then(Item::as_value), item.as_value_mut()) {
        *new.decor_mut() = old.decor().clone();
    }
    match table.get_mut(key) {
        Some(slot) => *slot = item,
        None => {
            table.insert(key, item);
        }
    }
}

/// A JSON value as TOML: tables inline, nulls left out.
pub fn toml_item(v: &Value) -> Item {
    toml_value(v).map_or(Item::None, Item::Value)
}

fn toml_value(v: &Value) -> Option<toml_edit::Value> {
    Some(match v {
        Value::Null => return None,
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().unwrap_or(0.0).into(),
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(a) => toml_edit::Value::Array(a.iter().filter_map(toml_value).collect::<Array>()),
        Value::Object(m) => {
            let mut t = InlineTable::new();
            for (k, v) in m {
                if let Some(v) = toml_value(v) {
                    t.insert(k, v);
                }
            }
            toml_edit::Value::InlineTable(t)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WRITTEN: &str = r#"# Notes my laps, by hand.
name = "Note my laps"
version = 1

[params]
file = { type = "path", default = "~/laps.txt" } # where they go

[needs]
commands = ["stopwatch.lap"]

# Each lap.
[[node]]
id = "lap"
kind = "event"
event = "stopwatch.lap"   # the stopwatch's

[[node]]
id = "old"
kind = "map"
pick = "seconds"

[[node]]
id = "write"
kind = "program"
argv = ["sh", "-c", "echo \"$FLOW_SECONDS\" >> \"$FLOW_FILE\""]
env = { FILE = "$file" }

[[wire]]
from = "lap.seconds"
to = ["write.seconds", "old.in"]

[layout]
lap = [0, 0]
old = [240, 80]
write = [240, 0]
"#;

    #[test]
    fn a_template_is_read_as_a_draft() {
        let d = Draft::parse(WRITTEN).unwrap();
        assert_eq!(d.title, "Note my laps");
        assert_eq!(d.nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["lap", "old", "write"]);
        assert_eq!(d.node("write").unwrap().settings["env"], json!({ "FILE": "$file" }));
        assert_eq!(d.wires.len(), 2);
        assert_eq!(d.wires[1], DraftWire { from: PortRef::parse("lap.seconds").unwrap(), to: PortRef::parse("old.in").unwrap() });
        assert_eq!(d.layout["old"], (240.0, 80.0));
    }

    #[test]
    fn a_draft_is_written_in_place_keeping_what_it_does_not_hold() {
        let mut d = Draft::parse(WRITTEN).unwrap();
        d.remove("old");
        d.layout.insert("lap".into(), (16.0, 8.0));
        let id = d.add("Note", "map", Map::from_iter([("template".to_owned(), json!("{seconds} s"))]), (480.0, 0.0));
        assert_eq!(id, "note");
        d.connect(PortRef::parse("lap.event").unwrap(), PortRef::parse("note.in").unwrap());
        d.node_mut("write").unwrap().settings.insert("timeout".into(), json!(5));
        let text = d.write(Some(WRITTEN));
        // What the editor doesn't hold, as it was, comments and all.
        for kept in ["# Notes my laps, by hand.\n", "file = { type = \"path\", default = \"~/laps.txt\" } # where they go\n", "[needs]\ncommands = [\"stopwatch.lap\"]\n", "# Each lap.\n[[node]]\nid = \"lap\"", "event = \"stopwatch.lap\"   # the stopwatch's\n"] {
            assert!(text.contains(kept), "lost {kept:?} from:\n{text}");
        }
        assert!(!text.contains("id = \"old\"") && !text.contains("old ="), "{text}");
        assert!(text.contains("to = [\"write.seconds\"]"), "{text}");
        assert!(text.contains("lap = [16, 8]") && text.contains("note = [480, 0]"), "{text}");
        assert!(text.find("[[node]]").unwrap() < text.find("[[wire]]").unwrap() && text.find("[[wire]]").unwrap() < text.find("[layout]").unwrap(), "{text}");
        assert_eq!(Draft::parse(&text).unwrap(), d);
        // And the runtime reads it.
        let t = graph::read(&text, &Map::new(), &graph::NoCatalog).unwrap();
        assert_eq!(t.nodes.len(), 3);
    }

    #[test]
    fn a_new_draft_is_written_whole() {
        let mut d = Draft { title: "Tick".into(), ..Draft::default() };
        d.add("every", "timer", Map::from_iter([("every".to_owned(), json!(1.5))]), (0.0, 0.0));
        d.add("say", "program", Map::from_iter([("argv".to_owned(), json!(["true"]))]), (240.0, 0.0));
        d.connect(PortRef::parse("every.tick").unwrap(), PortRef::parse("say.trigger").unwrap());
        // An input fed again is fed by the new wire alone.
        d.connect(PortRef::parse("every.tick").unwrap(), PortRef::parse("say.trigger").unwrap());
        assert_eq!(d.wires.len(), 1);
        let text = d.write(None);
        assert!(text.starts_with("name = \"Tick\"\nversion = 1\n"), "{text}");
        assert_eq!(Draft::parse(&text).unwrap(), d);
        assert!(d.check(&graph::NoCatalog).is_ok(), "{:?}", d.check(&graph::NoCatalog).err());
        assert_eq!(d.fresh_id("every"), "every-2");
        assert_eq!(d.fresh_id("Lap time!"), "lap-time");
    }
}
