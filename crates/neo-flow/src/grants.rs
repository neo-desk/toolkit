//! What a flow needs, in plain words, and what the person granted it.
//!
//! A flow's needs are what its template's `[needs]` lists and what its
//! nodes use (every command, event, setting, program, model and secret),
//! each with a key (`command:mail.send`). The first time an instance runs,
//! and whenever its needs grow, it waits until they are granted; the
//! grant is kept per instance, and the runtime refuses any call outside
//! it, whatever the graph says.

use std::path::Path;

use neo_desktop::control::schema::{Effect, Param, Type};
use serde_json::{Value, json};

use crate::graph::{Catalog, Kind, Template, effect_of};

/// One thing a flow needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    /// `command:mail.send`, `program:sh -c …`, `folder:~/Mail`, `budget`.
    pub key: String,
    /// What it means, in plain words.
    pub what: String,
}

/// How much an instance may spend on models.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Budget {
    pub turns_per_run: u64,
    pub tokens_per_run: u64,
    pub dollars_per_run: f64,
    pub tokens_per_day: u64,
    pub dollars_per_day: f64,
}

impl Default for Budget {
    /// What a flow with agents gets when its template sets none.
    fn default() -> Self {
        Self { turns_per_run: 50, tokens_per_run: 500_000, dollars_per_run: 2.0, tokens_per_day: 5_000_000, dollars_per_day: 10.0 }
    }
}

impl Budget {
    /// `[needs.budget]`, anything it leaves out from the default.
    pub fn of(tpl: &Template) -> Budget {
        let d = Budget::default();
        let b = tpl.needs.get("budget");
        let num = |k: &str| b.and_then(|b| b.get(k)).and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0);
        Budget {
            turns_per_run: num("turns-per-run").map_or(d.turns_per_run, |n| n as u64),
            tokens_per_run: num("tokens-per-run").map_or(d.tokens_per_run, |n| n as u64),
            dollars_per_run: num("dollars-per-run").unwrap_or(d.dollars_per_run),
            tokens_per_day: num("tokens-per-day").map_or(d.tokens_per_day, |n| n as u64),
            dollars_per_day: num("dollars-per-day").unwrap_or(d.dollars_per_day),
        }
    }

    pub fn words(&self) -> String {
        format!(
            "Spend on models at most {} turns, {} tokens and ${:.2} a run, and {} tokens and ${:.2} a day",
            self.turns_per_run, self.tokens_per_run, self.dollars_per_run, self.tokens_per_day, self.dollars_per_day
        )
    }
}

/// `sh -c "cat x"`: a command line as a person reads it.
pub fn command_line(argv: &[String]) -> String {
    argv.iter().map(|a| if a.is_empty() || a.contains(char::is_whitespace) || a.contains('"') { format!("\"{}\"", a.replace('"', "\\\"")) } else { a.clone() }).collect::<Vec<_>>().join(" ")
}

/// A program's need: its command line as written, and, when its `args`
/// input is wired, that the flow adds arguments to it as it runs.
pub fn program_key(node: &crate::graph::Node, args_wired: bool) -> String {
    format!("program:{}{}", command_line(&argv_of(node)), if args_wired { " +args" } else { "" })
}

fn program_words(key: &str) -> String {
    match key.strip_suffix(" +args") {
        Some(line) => format!("Run the program `{line}` with more arguments that the flow adds as it runs, which can do anything you can"),
        None => format!("Run the program `{key}`, which can do anything you can"),
    }
}

/// Names of text arguments that hold a file's path.
pub const PATH_NAMES: [&str; 9] = ["path", "paths", "file", "files", "folder", "dir", "directory", "dest", "destination"];
/// Names of text arguments that hold a web address.
pub const URL_NAMES: [&str; 7] = ["url", "urls", "link", "href", "uri", "webhook", "endpoint"];

/// A file or a site a value reaches.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    File(String),
    Site(String),
}

fn looks_like_path(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('/') || s == "~" || s.starts_with("~/") || s.starts_with("./") || s.starts_with("../") || s.starts_with("\\\\") || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
}

/// Every file and site in `v`, an argument called `name` of type `ty` (or
/// of a type not known): by its type, inside lists and records too; by its
/// name for text; and, for a value of no known type, anything that looks
/// like a path or a web address.
pub fn places(ty: Option<&Type>, name: &str, v: &Value, out: &mut Vec<Place>) {
    match (ty, v) {
        (_, Value::Null) => {}
        (Some(Type::Path | Type::File | Type::Image), Value::String(s)) => out.push(Place::File(s.clone())),
        (Some(Type::Url), Value::String(s)) => out.push(Place::Site(s.clone())),
        (Some(Type::List(t)), Value::Array(items)) => items.iter().for_each(|i| places(Some(t), name, i, out)),
        (Some(Type::Record(ps)), Value::Object(m)) => {
            for (k, f) in m {
                places(ps.iter().find(|p| &p.name == k).map(|p| &p.ty), k, f, out);
            }
        }
        (Some(Type::Text), Value::String(s)) => {
            if PATH_NAMES.contains(&name) {
                out.push(Place::File(s.clone()));
            } else if URL_NAMES.contains(&name) {
                out.push(Place::Site(s.clone()));
            }
        }
        (Some(Type::Bool | Type::Number | Type::Integer | Type::Time | Type::OneOf(_) | Type::Unit), _) if !v.is_array() && !v.is_object() && !v.is_string() => {}
        // No type known, any, or a value not of its type (which the app
        // may still take): whatever looks like a path or a web address.
        (_, Value::String(s)) => {
            if s.contains("://") || URL_NAMES.contains(&name) {
                out.push(Place::Site(s.clone()));
            } else if looks_like_path(s) || PATH_NAMES.contains(&name) {
                out.push(Place::File(s.clone()));
            }
        }
        (_, Value::Array(items)) => items.iter().for_each(|i| places(None, name, i, out)),
        (_, Value::Object(m)) => m.iter().for_each(|(k, f)| places(None, k, f, out)),
        _ => {}
    }
}

/// Whether a command with these arguments (none known: any) can be given
/// files, and sites.
pub fn touches(params: Option<&[Param]>) -> (bool, bool) {
    fn ty(t: &Type, name: &str) -> (bool, bool) {
        match t {
            Type::Path | Type::File | Type::Image => (true, false),
            Type::Url => (false, true),
            Type::Any | Type::Json => (true, true),
            Type::Text => (PATH_NAMES.contains(&name), URL_NAMES.contains(&name)),
            Type::List(t) => ty(t, name),
            Type::Record(ps) => ps.iter().map(|p| ty(&p.ty, &p.name)).fold((false, false), |a, b| (a.0 || b.0, a.1 || b.1)),
            _ => (false, false),
        }
    }
    match params {
        None => (true, true),
        Some(ps) => ps.iter().map(|p| ty(&p.ty, &p.name)).fold((false, false), |a, b| (a.0 || b.0, a.1 || b.1)),
    }
}

pub fn argv_of(node: &crate::graph::Node) -> Vec<String> {
    node.settings.get("argv").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// The model key an agent node needs: `claude-code`, `anthropic:claude-opus-5-6`.
pub fn model_key(node: &crate::graph::Node) -> String {
    let backend = node.text("backend").unwrap_or("claude-code");
    match node.text("model").filter(|m| !m.is_empty()) {
        Some(m) => format!("{backend}:{m}"),
        None => backend.to_owned(),
    }
}

/// The secret an agent or program node is handed, if any.
pub fn secret_of(node: &crate::graph::Node) -> Option<String> {
    match (node.kind, node.text("secret")) {
        (_, Some(s)) if !s.is_empty() => Some(s.to_owned()),
        (Kind::Agent, _) if node.text("backend") == Some("anthropic") => Some("anthropic".into()),
        _ => None,
    }
}

fn command_words(name: &str, effect: Option<Effect>) -> String {
    match effect {
        Some(Effect::Read) => format!("Run {name}, which only looks"),
        Some(Effect::Change) => format!("Run {name}, which changes things on this computer"),
        _ => format!("Run {name}, which reaches other people or can't be undone; it waits for your yes each time"),
    }
}

fn model_words(key: &str) -> String {
    match key.split_once(':') {
        Some(("claude-code", m)) => format!("Use Claude Code with the model {m}, which may cost money"),
        Some(("anthropic", m)) => format!("Use the Anthropic API with the model {m}, which costs money"),
        _ if key == "claude-code" => "Use Claude Code, which may cost money".into(),
        _ if key == "anthropic" => "Use the Anthropic API, which costs money".into(),
        _ => format!("Use the model {key}"),
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// Everything the flow needs: what `[needs]` lists and what its nodes use.
pub fn needs(tpl: &Template, catalog: &dyn Catalog) -> Vec<Need> {
    let mut out: Vec<Need> = vec![];
    let mut add = |key: String, what: String| {
        if !out.iter().any(|n| n.key == key) {
            out.push(Need { key, what });
        }
    };
    let declared = &tpl.needs;
    for c in strings(declared.get("commands")) {
        let effect = if c.contains('*') { None } else { catalog.command(&c).and_then(|s| s.effect) };
        add(format!("command:{c}"), if c.contains('*') { format!("Run any of the commands {c}; those that reach other people wait for your yes each time") } else { command_words(&c, effect) });
    }
    let (mut files, mut sites) = (false, false);
    for n in &tpl.nodes {
        match n.kind {
            Kind::Command => {
                let c = n.text("command").unwrap_or_default();
                let (f, w) = touches(catalog.command(c).and_then(|s| s.params).as_deref());
                files |= f;
                sites |= w;
                if !strings(declared.get("commands")).iter().any(|p| neo_desktop::control::glob::matches(p, c)) {
                    add(format!("command:{c}"), command_words(c, effect_of(n, catalog)));
                }
            }
            Kind::Event => {
                let e = n.text("event").unwrap_or_default();
                add(format!("event:{e}"), format!("Start when {e} happens"));
            }
            Kind::Setting => {
                let (a, s) = (n.text("app").unwrap_or_default(), n.text("setting").unwrap_or_default());
                add(format!("setting:{a}.{s}"), format!("Read {a}'s setting {s}"));
            }
            Kind::Program => {
                let wired = tpl.wires.iter().any(|w| w.to.iter().any(|t| t.node == n.id && t.port == "args"));
                let key = program_key(n, wired);
                add(key.clone(), program_words(&key["program:".len()..]));
            }
            Kind::Agent => {
                let key = model_key(n);
                add(format!("model:{key}"), model_words(&key));
            }
            _ => {}
        }
        if let Some(s) = secret_of(n) {
            add(format!("secret:{s}"), format!("Hand the key “{s}” from your keychain to {}, and to nothing else", n.id));
        }
    }
    for e in strings(declared.get("events")) {
        add(format!("event:{e}"), format!("Start when {e} happens"));
    }
    if let Some(Value::Array(ps)) = declared.get("programs") {
        for p in ps {
            let argv = strings(Some(p));
            if !argv.is_empty() {
                let line = command_line(&argv);
                add(format!("program:{line}"), program_words(&line));
            }
        }
    }
    let folders = strings(declared.get("folders"));
    for f in &folders {
        add(format!("folder:{f}"), format!("Use files in {f}, and no other folder"));
    }
    if folders.is_empty() && files {
        add("folder:*".into(), "Use any file on this computer: the flow names no folders to keep to".into());
    }
    let hosts = strings(declared.get("hosts"));
    for h in &hosts {
        add(format!("host:{h}"), format!("Reach {h}, and no other site"));
    }
    if hosts.is_empty() && sites {
        add("host:*".into(), "Reach any site: the flow names no sites to keep to".into());
    }
    for m in strings(declared.get("models")) {
        add(format!("model:{m}"), model_words(&m));
    }
    for s in strings(declared.get("secrets")) {
        add(format!("secret:{s}"), format!("Use the key “{s}” from your keychain"));
    }
    if tpl.nodes.iter().any(|n| n.kind == Kind::Agent) || declared.get("budget").is_some() {
        add("budget".into(), Budget::of(tpl).words());
    }
    out
}

/// What the person granted an instance, kept in `<data>/<name>/grant.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grant {
    /// Every need they were shown.
    pub reviewed: Vec<String>,
    /// Those they granted.
    pub granted: Vec<String>,
    pub by: String,
    pub at: f64,
}

impl Grant {
    pub fn load(dir: &Path) -> Option<Grant> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("grant.json")).ok()?).ok()?;
        Some(Grant { reviewed: strings(v.get("reviewed")), granted: strings(v.get("granted")), by: v["by"].as_str().unwrap_or_default().to_owned(), at: v["at"].as_f64().unwrap_or(0.0) })
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
        let text = json!({ "reviewed": self.reviewed, "granted": self.granted, "by": self.by, "at": self.at }).to_string();
        std::fs::write(dir.join("grant.json"), text).map_err(|e| format!("could not keep the grant: {e}"))
    }

    /// Whether every need has been shown to the person.
    pub fn covers(&self, needs: &[Need]) -> bool {
        needs.iter().all(|n| self.reviewed.contains(&n.key))
    }

    pub fn has(&self, key: &str) -> bool {
        self.granted.iter().any(|g| g == key)
    }

    /// Whether running `command` is granted: by name, or by a pattern
    /// such as `code.*`.
    pub fn command(&self, command: &str) -> bool {
        self.granted.iter().filter_map(|g| g.strip_prefix("command:")).any(|p| p == command || (p.contains('*') && neo_desktop::control::glob::matches(p, command)))
    }

    /// The folders granted, `*` for any.
    pub fn folders(&self) -> Vec<String> {
        self.granted.iter().filter_map(|g| g.strip_prefix("folder:")).map(str::to_owned).collect()
    }

    /// The sites granted, `*` for any.
    pub fn hosts(&self) -> Vec<String> {
        self.granted.iter().filter_map(|g| g.strip_prefix("host:")).map(str::to_owned).collect()
    }

    /// Whether `place` is within what was granted: a file in a folder
    /// granted, a site granted, or anything where `*` was.
    pub fn allows(&self, place: &Place) -> bool {
        match place {
            Place::File(p) => {
                let f = self.folders();
                f.iter().any(|f| f == "*") || inside(p, &f)
            }
            Place::Site(u) => {
                let h = self.hosts();
                h.iter().any(|h| h == "*") || on_host(u, &h)
            }
        }
    }
}

/// The answer to `flow.needs`.
pub fn needs_json(flow: &str, needs: &[Need], grant: Option<&Grant>) -> Value {
    let granted = |k: &str| grant.is_some_and(|g| g.has(k));
    let waiting = !grant.is_some_and(|g| g.covers(needs));
    json!({
        "flow": flow,
        "granted": !waiting,
        "waiting": waiting,
        "by": grant.map(|g| g.by.clone()),
        "needs": needs.iter().map(|n| json!({ "key": n.key, "what": n.what, "granted": granted(&n.key) })).collect::<Vec<_>>(),
    })
}

/// Whether `path` is inside one of `folders` (`~/` is the home folder),
/// with links followed as far as the path exists. A relative path is
/// inside none, as where it leads depends on who reads it.
pub fn inside(path: &str, folders: &[String]) -> bool {
    let expand = |p: &str| match p.strip_prefix("~/") {
        Some(rest) => neo_desktop::fs::home_dir().join(rest),
        None if p == "~" => neo_desktop::fs::home_dir(),
        None => std::path::PathBuf::from(p),
    };
    let p = expand(path);
    if !p.is_absolute() {
        return false;
    }
    let p = resolve(&p);
    folders.iter().filter(|f| *f != "*").any(|f| p.starts_with(resolve(&expand(f))))
}

/// `a/./b/../c` as `a/c`, with the longest part of it that exists
/// resolved on the disk (links followed), and the rest as written.
fn resolve(p: &Path) -> std::path::PathBuf {
    let p = normalise(p);
    let mut existing = p.clone();
    let mut rest = vec![];
    loop {
        if let Ok(real) = std::fs::canonicalize(&existing) {
            let mut out = real;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (existing.file_name().map(std::ffi::OsStr::to_owned), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => return p,
        }
    }
}

/// `a/./b/../c` as `a/c`, without touching the disk.
fn normalise(p: &Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The host of a web address, as a browser reads it (WHATWG): only
/// `http` and `https`, and none for an address with a backslash, a user
/// name or password, or spaces, which parsers read differently.
pub fn host_of(url: &str) -> Option<String> {
    if url.contains('\\') || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let u = url::Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    u.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()).filter(|h| !h.is_empty())
}

/// Whether `url` is on one of `hosts`, or a subdomain of one.
pub fn on_host(url: &str, hosts: &[String]) -> bool {
    host_of(url).is_some_and(|h| hosts.iter().map(|g| g.to_ascii_lowercase()).any(|g| h == g || h.ends_with(&format!(".{g}"))))
}

/// Makes a grant of `keys` (all needs if none), by `by`.
pub fn grant(needs: &[Need], keys: Option<&[String]>, by: &str) -> Result<Grant, String> {
    let all: Vec<String> = needs.iter().map(|n| n.key.clone()).collect();
    let granted = match keys {
        None => all.clone(),
        Some(ks) => {
            if let Some(bad) = ks.iter().find(|k| !all.contains(k)) {
                return Err(format!("the flow doesn't ask for {bad}"));
            }
            ks.to_vec()
        }
    };
    Ok(Grant { reviewed: all, granted, by: by.to_owned(), at: crate::log::now() })
}

/// The answer's `by` when no one is named: who runs the runtime.
pub fn someone(how: &str) -> String {
    let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_else(|_| "someone".into());
    format!("{user} via {how}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Schemas, read};
    use serde_json::Map;

    fn catalog() -> Schemas {
        let mut s = Schemas::default();
        s.add(&json!([{ "name": "mail.send", "params": [{ "name": "to", "type": "text", "optional": false }], "result": null, "effect": "outward" }, { "name": "files.rename", "params": [], "result": null, "effect": "change" }]), &json!([]));
        s
    }

    const FLOW: &str = r#"
[needs]
folders = ["~/Mail"]
hosts = ["example.com"]
[needs.budget]
dollars-per-day = 1.5
[[node]]
id = "go"
kind = "manual"
[[node]]
id = "fetch"
kind = "program"
argv = ["sh", "-c", "cat page.html"]
[[node]]
id = "reader"
kind = "agent"
backend = "anthropic"
model = "claude-opus-5-6"
[[node]]
id = "send"
kind = "command"
command = "mail.send"
[[wire]]
from = "go.out"
to = "fetch.trigger"
[[wire]]
from = "fetch.stdout"
to = "reader.prompt"
[[wire]]
from = "send.tool"
to = "reader.tools"
"#;

    #[test]
    fn needs_are_listed_in_plain_words() {
        let t = read(FLOW, &Map::new(), &catalog()).unwrap();
        let n = needs(&t, &catalog());
        let keys: Vec<&str> = n.iter().map(|n| n.key.as_str()).collect();
        assert_eq!(keys, ["program:sh -c \"cat page.html\"", "model:anthropic:claude-opus-5-6", "secret:anthropic", "command:mail.send", "folder:~/Mail", "host:example.com", "budget"]);
        let what = |k: &str| n.iter().find(|n| n.key == k).unwrap().what.clone();
        assert!(what("command:mail.send").contains("waits for your yes each time"));
        assert!(what("program:sh -c \"cat page.html\"").contains("can do anything you can"));
        assert!(what("model:anthropic:claude-opus-5-6").contains("costs money"));
        assert!(what("secret:anthropic").contains("to reader, and to nothing else"));
        assert!(what("budget").contains("$1.50 a day"), "{}", what("budget"));
    }

    #[test]
    fn a_grant_covers_what_was_shown_and_allows_what_was_granted() {
        let dir = tempfile::tempdir().unwrap();
        let t = read(FLOW, &Map::new(), &catalog()).unwrap();
        let n = needs(&t, &catalog());
        let g = grant(&n, Some(&["command:mail.send".to_owned(), "folder:~/Mail".to_owned()]), "ada via test").unwrap();
        g.save(dir.path()).unwrap();
        let g = Grant::load(dir.path()).unwrap();
        assert!(g.covers(&n) && g.command("mail.send") && !g.has("budget"));
        assert_eq!(g.by, "ada via test");
        assert!(grant(&n, Some(&["command:rm".to_owned()]), "x").is_err());
        // More needs than were shown: not covered.
        let more = read(&FLOW.replace("hosts = [\"example.com\"]", "hosts = [\"example.com\", \"evil.test\"]"), &Map::new(), &catalog()).unwrap();
        assert!(!g.covers(&needs(&more, &catalog())));
        let pattern = Grant { granted: vec!["command:code.*".into()], ..Grant::default() };
        assert!(pattern.command("code.open") && !pattern.command("files.open"));
    }

    #[test]
    fn folders_and_hosts_are_checked() {
        let home = neo_desktop::fs::home_dir();
        let folders = vec!["~/Mail".to_owned()];
        assert!(inside(&home.join("Mail/a.txt").display().to_string(), &folders));
        assert!(inside("~/Mail/x/../y", &folders));
        assert!(!inside("~/Mail/../.ssh/id", &folders));
        assert!(!inside("/etc/passwd", &folders));
        assert_eq!(host_of("https://Example.com:8080/a?b").as_deref(), Some("example.com"));
        assert_eq!(host_of("https://user@example.com/"), None, "a user name reads differently in different parsers");
        assert!(!inside("Mail/a.txt", &folders), "a relative path is inside nothing");
        assert!(on_host("https://api.example.com/x", &["example.com".to_owned()]));
        assert!(!on_host("https://example.com.evil.test/", &["example.com".to_owned()]));
    }
}
