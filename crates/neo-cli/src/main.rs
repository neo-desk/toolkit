//! `neo`: drives the Neo apps that are running, from a terminal or a
//! script, as `swaymsg` and `hyprctl` do a window manager.
//!
//!     neo run code.open src/main.rs      run a command in the running NeoCode
//!     neo get code editor.tabSize        a setting as it stands, after rules
//!     neo watch code saved               print events as they happen
//!     neo list commands code             what an app offers: arguments, results, effects, help
//!     neo list apps                      the apps running now
//!     neo config check                   read every settings file, and say what is wrong
//!     neo flow run name-screenshots      start a run of a flow, in the running neo-flow
//!     neo apps                           every Neo app, its version and whether there is an update
//!     neo install files                  install an app from its releases, or update it
//!     neo update                         update every app that has an update
//!     neo uninstall files --data         remove an app, with its settings and data
//!     neo reinstall files                remove every copy of an app and install it again
//!
//! Each app listens on a socket of its own; see `neo_desktop::control::ipc`.

use std::io::Write;
use std::process::ExitCode;

use neo_desktop::control::{Invocation, Shape, ipc};
use neo_desktop::update;
use neo_xtask::catalog::{self, Listing};
use neo_xtask::launcher;
use serde_json::{Value, json};

const HELP: &str = "neo: drive the Neo apps that are running.

Usage:
  neo run COMMAND [ARGS...]        Run a command, such as code.open src/main.rs
  neo get APP SETTING [--path P] [--project P]
                                   A setting as it stands, after per-machine blocks and the
                                   rules that hold for that path or project
  neo watch APP [EVENT...]         Print APP's events as they happen, one JSON object a line
  neo list commands|events|keys|problems APP [--json]
                                   What APP offers, with each command's arguments, result and
                                   what it does (read, change or outward), the keys bound in it,
                                   or mistakes in its files; --json gives them as JSON Schema too
  neo list apps                    The apps running now
  neo config check                 Read every settings file and say what is wrong in them
  neo flow list                    The flows (in the flows folder), and which are on and running
  neo flow enable NAME [P=VALUE..] Turn a flow on, with values for its parameters
  neo flow disable NAME            Turn a flow off, stopping its runs
  neo flow run NAME [INPUT]        Start a run at the flow's manual nodes
  neo flow status NAME             What the flow is doing, and its latest runs
  neo flow log NAME [RUN]          Everything one run did (the latest, without RUN)
  neo flow stop NAME | stop-all    Stop a flow's runs, or every run
  neo flow check FILE              Read a flow's template and say what is wrong in it
  neo flow needs NAME              What a flow needs, in plain words, and what it was granted
  neo flow grant NAME [KEY..]      Grant a flow what it needs (from NeoShell or the editor only)
  neo flow approvals               Every question waiting for you
  neo flow answer ID ANSWER        Answer one (from NeoShell or the editor only)
  neo config path                  Where the settings files are
  neo apps                         Every Neo app: the version installed, and the newest on the
                                   channel it follows
  neo install APP...               Install APP from its releases, or update it if it is here
  neo update [APP...]              Update APP, or every installed app that has an update
  neo uninstall APP... [--data]    Remove every copy of APP, from a release or built from source;
                                   with --data, its own settings and data too
  neo reinstall APP... [--data]    Remove APP as uninstall does and install it again from its
                                   channel's release

APP is an app's short name: code, files, recorder, shell, settings… (neo-code works too).
An argument that reads as JSON (12, true, [1,2]) is passed as that; anything else as text.
A command with typed arguments refuses one that does not fit, saying why; a command that
answers with a value (a query) has it printed.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words.as_slice() {
        [] | ["help" | "-h" | "--help", ..] => {
            println!("{HELP}");
            Ok(())
        }
        ["run", command, rest @ ..] => run(command, rest),
        ["get", app, setting, rest @ ..] => get(app, setting, rest),
        ["watch", app, events @ ..] => watch(app, events),
        ["list", "apps"] => {
            ipc::running().iter().for_each(|p| println!("{p}"));
            Ok(())
        }
        ["list", what @ ("commands" | "events" | "keys" | "problems"), app] => list(what, app, false),
        ["list", what @ ("commands" | "events" | "keys" | "problems"), app, "--json"] | ["list", what @ ("commands" | "events" | "keys" | "problems"), "--json", app] => list(what, app, true),
        ["config", "check"] => check(),
        ["flow", rest @ ..] => flow(rest),
        ["apps"] => apps(),
        ["install", names @ ..] if !names.is_empty() => install(names, true),
        ["update"] => install(&[], false),
        ["update", names @ ..] => install(names, false),
        ["uninstall" | "reinstall", ..] => remove(&words),
        ["config", "path"] => {
            println!("{}", neo_desktop::config_dir().display());
            Ok(())
        }
        _ => Err(format!("That is not something neo does.\n\n{HELP}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("neo: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `code` from `code`, `neo-code` or `code.open`.
fn prefix(app: &str) -> &str {
    let app = app.strip_prefix("neo-").unwrap_or(app);
    app.split('.').next().unwrap_or(app)
}

fn arg(text: &str) -> Value {
    serde_json::from_str::<Value>(text).ok().filter(|v| !v.is_string()).unwrap_or_else(|| Value::String(text.to_owned()))
}

fn run(command: &str, rest: &[&str]) -> Result<(), String> {
    let run = Invocation { name: command.to_owned(), args: rest.iter().map(|a| arg(a)).collect() };
    match ipc::ask(prefix(command), &json!({ "run": run.name, "args": run.args }))? {
        // Handed over: nothing more to say.
        Value::Bool(true) | Value::Null => {}
        Value::String(s) => println!("{s}"),
        v => println!("{v}"),
    }
    Ok(())
}

fn get(app: &str, setting: &str, rest: &[&str]) -> Result<(), String> {
    let mut known = serde_json::Map::new();
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        let field = flag.strip_prefix("--").ok_or_else(|| format!("{flag}: give --path or --project, or another field a rule names"))?;
        let value = rest.next().ok_or_else(|| format!("{flag} needs a value"))?;
        known.insert(field.to_owned(), Value::String(absolute(value)));
    }
    match ipc::ask(prefix(app), &json!({ "get": setting, "known": known }))? {
        Value::Null => Err(format!("{setting} is not set in {}'s files", prefix(app))),
        Value::String(s) => {
            println!("{s}");
            Ok(())
        }
        v => {
            println!("{v}");
            Ok(())
        }
    }
}

fn absolute(path: &str) -> String {
    std::path::absolute(path).map_or_else(|_| path.to_owned(), |p| p.to_string_lossy().into_owned())
}

fn watch(app: &str, events: &[&str]) -> Result<(), String> {
    let wants: Vec<String> = events.iter().map(|e| (*e).to_owned()).collect();
    let mut out = std::io::stdout();
    ipc::watch(prefix(app), &wants, |e| writeln!(out, "{e}").and_then(|()| out.flush()).is_ok())
}

fn list(what: &str, app: &str, as_json: bool) -> Result<(), String> {
    let p = prefix(app);
    let Value::Array(items) = ipc::ask(p, &json!({ "list": what }))? else { return Err(format!("{p} answered with something that is not a list")) };
    if as_json {
        println!("{}", serde_json::to_string_pretty(&items).unwrap_or_default());
        return Ok(());
    }
    if items.is_empty() {
        println!("{}", if what == "problems" { "No mistakes.".to_owned() } else { format!("{p} has no {what}.") });
    }
    for i in &items {
        let s = |k: &str| i.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        match what {
            "commands" => {
                let typed = |p: &Value| format!("{}{}: {}", p["name"].as_str().unwrap_or(""), if p["optional"] == json!(true) { "?" } else { "" }, p["type"].as_str().unwrap_or("any"));
                let sig = match i.get("params").and_then(Value::as_array) {
                    Some(ps) => format!("({})", ps.iter().map(typed).collect::<Vec<_>>().join(", ")),
                    None => s("args"),
                };
                let result = i.get("result").and_then(Value::as_str).map(|r| format!(" -> {r}")).unwrap_or_default();
                let effect = i.get("effect").and_then(Value::as_str).unwrap_or("effect not said");
                println!("{:<34} {}  [{effect}]\n{:<34} {}", s("name"), format!("{sig}{result}").trim(), "", s("help"));
            }
            "events" => {
                let fields = i.get("params").and_then(Value::as_array).map(|ps| ps.iter().map(|p| match p["type"].as_str() {
                    Some("any") | None => format!("{}{}", p["name"].as_str().unwrap_or(""), if p["optional"] == json!(true) { "?" } else { "" }),
                    Some(t) => format!("{}{}: {t}", p["name"].as_str().unwrap_or(""), if p["optional"] == json!(true) { "?" } else { "" }),
                }).collect::<Vec<_>>().join(", ")).unwrap_or_else(|| s("fields"));
                println!("{:<34} {}", if fields.is_empty() { s("name") } else { format!("{} {{{fields}}}", s("name")) }, s("help"));
            }
            "keys" => println!("{:<24} {}", if s("mode").is_empty() { s("keys") } else { format!("[{}] {}", s("mode"), s("keys")) }, s("run")),
            _ => println!("{}", i.as_str().unwrap_or_default()),
        }
    }
    Ok(())
}

/// `neo flow …`: asks the running neo-flow.
fn flow(words: &[&str]) -> Result<(), String> {
    let ask = |command: &str, args: Value| match ipc::ask("flow", &json!({ "run": format!("flow.{command}"), "args": args })) {
        Err(e) if e.contains("is not running") => Err("neo-flow is not running; start it with `neo-flow` (it is meant to start at login)".to_owned()),
        other => other,
    };
    let at = |t: &Value| t.as_f64().map(|t| chrono::DateTime::from_timestamp(t as i64, 0).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()).unwrap_or_default();
    let run_line = |r: &Value| format!("run {:<5} {:<8} {}  from {}{}", r["run"], r["state"].as_str().unwrap_or(""), at(&r["started"]), r["trigger"].as_str().unwrap_or(""), r["reason"].as_str().map(|w| format!(": {w}")).unwrap_or_default());
    match words {
        ["list"] => {
            let Value::Array(flows) = ask("list", json!({}))? else { return Err("neo-flow answered with something that is not a list".into()) };
            if flows.is_empty() {
                println!("No flows. Put NAME.flow.toml in {}.", neo_desktop::config_dir().join("flows").display());
            }
            for f in flows {
                println!("{:<24} {:<4} {} running  {}", f["name"].as_str().unwrap_or(""), if f["enabled"] == json!(true) { "on" } else { "off" }, f["running"], f["title"].as_str().unwrap_or(""));
            }
        }
        ["enable", name, params @ ..] => {
            let mut bound = serde_json::Map::new();
            for p in params {
                let (k, v) = p.split_once('=').ok_or_else(|| format!("{p}: give parameters as NAME=VALUE"))?;
                bound.insert(k.to_owned(), arg(v));
            }
            let s = ask("enable", json!({ "name": name, "params": bound }))?;
            println!("{name} is on. {}", s["title"].as_str().unwrap_or(""));
        }
        ["disable", name] => {
            ask("disable", json!({ "name": name }))?;
            println!("{name} is off.");
        }
        ["run", name, input @ ..] => {
            let input = match input {
                [] => json!({}),
                [one] => arg(one),
                more => json!(more),
            };
            let s = ask("start", json!({ "name": name, "input": input }))?;
            for r in s["runs"].as_array().into_iter().flatten() {
                println!("Started run {r} of {name}; `neo flow log {name} {r}` shows it.");
            }
        }
        ["status", name] => {
            let s = ask("status", json!({ "name": name }))?;
            println!("{name}: {}", s["title"].as_str().unwrap_or(""));
            println!("going: {}, tasks running: {}, waiting: {}", s["going"].as_array().map_or(0, Vec::len), s["tasks"].as_array().map_or(0, Vec::len), s["waiting"]);
            s["runs"].as_array().into_iter().flatten().for_each(|r| println!("  {}", run_line(r)));
        }
        ["log", name, run @ ..] => {
            let run = match run {
                [] => Value::Null,
                [r] => json!(r.parse::<i64>().map_err(|_| format!("{r} is not a run's number"))?),
                _ => return Err("give one run's number".into()),
            };
            let d = ask("log", json!({ "name": name, "run": run }))?;
            println!("{}", run_line(&d));
            for f in d["firings"].as_array().into_iter().flatten() {
                let outs = f["outputs"].as_object().map(|o| o.iter().map(|(k, v)| format!("{k}={}{}", v["value"], if v["trust"] == json!("trusted") { "" } else { " (untrusted)" })).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                println!("  {:<16} {outs}", f["node"].as_str().unwrap_or(""));
            }
            for t in d["tasks"].as_array().into_iter().flatten() {
                let result = t["result"].as_object().map(|o| o.iter().filter(|(k, _)| *k != "done" && *k != "lines").map(|(k, v)| format!("{k}={}", v["value"])).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                println!("  task {:<11} {:<9} attempt {}  {result}", t["node"].as_str().unwrap_or(""), t["state"].as_str().unwrap_or(""), t["attempt"]);
            }
        }
        ["stop", name] => {
            let s = ask("stop", json!({ "name": name }))?;
            println!("Stopped {} run(s) of {name}.", s["stopped"].as_array().map_or(0, Vec::len));
        }
        ["stop-all"] => {
            let s = ask("stop-all", json!({}))?;
            println!("Stopped {} run(s).", s["stopped"]);
        }
        ["check", file] => {
            let c = ask("check", json!({ "path": absolute(file) }))?;
            if c["ok"] == json!(true) {
                println!("{file}: {} ({} nodes): no mistakes.", c["title"].as_str().unwrap_or(""), c["nodes"]);
                c["warnings"].as_array().into_iter().flatten().for_each(|w| println!("warning: {}", w["text"].as_str().unwrap_or("")));
            } else {
                c["problems"].as_array().into_iter().flatten().for_each(|p| println!("{}", p.as_str().unwrap_or("")));
                return Err(format!("{file} has mistakes"));
            }
        }
        ["needs", name] => {
            let n = ask("needs", json!({ "name": name }))?;
            println!("{name} {}:", if n["waiting"] == json!(true) { "waits for you to grant what it needs" } else { "was granted" });
            for need in n["needs"].as_array().into_iter().flatten() {
                println!("  [{}] {}  ({})", if need["granted"] == json!(true) { "x" } else { " " }, need["what"].as_str().unwrap_or(""), need["key"].as_str().unwrap_or(""));
            }
        }
        ["grant", name, keys @ ..] => {
            let keys = if keys.is_empty() { Value::Null } else { json!(keys) };
            let n = ask("grant", json!({ "name": name, "keys": keys, "by": format!("{} via neo", std::env::var("USER").unwrap_or_else(|_| "someone".into())) }))?;
            let granted = n["needs"].as_array().map_or(0, |a| a.iter().filter(|x| x["granted"] == json!(true)).count());
            println!("Granted {name} {granted} of what it needs.");
        }
        ["approvals"] => {
            let Value::Array(qs) = ask("approvals", json!({}))? else { return Err("neo-flow answered with something that is not a list".into()) };
            if qs.is_empty() {
                println!("Nothing is waiting for you.");
            }
            for q in qs {
                println!("{}\n  {}\n  {}", q["id"].as_str().unwrap_or(""), q["question"].as_str().unwrap_or(""), q["action"].as_str().unwrap_or(""));
                for f in q["from"].as_array().into_iter().flatten() {
                    println!("  careful: {} came from {}", f["arg"].as_str().unwrap_or(""), f["source"].as_str().unwrap_or(""));
                }
                println!("  answers: {}", q["answers"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default());
            }
        }
        ["answer", id, answer] => {
            let a = ask("answer", json!({ "id": id, "answer": answer, "by": format!("{} via neo", std::env::var("USER").unwrap_or_else(|_| "someone".into())) }))?;
            println!("Answered {} with {}.", a["id"].as_str().unwrap_or(""), a["answer"].as_str().unwrap_or(""));
        }
        _ => return Err(format!("That is not something neo flow does.\n\n{HELP}")),
    }
    Ok(())
}

/// Reads the desktop's file and each app's, and says what is wrong; with
/// an app running, also whether its keys and hooks name commands it has.
fn check() -> Result<(), String> {
    let desktop = neo_desktop::config::desktop_path();
    let apps_dir = desktop.parent().map(|d| d.join("apps")).unwrap_or_default();
    let mut apps: Vec<String> = std::fs::read_dir(&apps_dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.strip_suffix(".toml").map(str::to_owned)).collect();
    apps.sort();
    let mut problems = vec![];
    let machine = neo_desktop::control::shape::Machine::this();
    let own = Shape::read(std::slice::from_ref(&desktop), &machine);
    problems.extend(own.problems.iter().cloned());
    let read = 1 + apps.len();
    for app in &apps {
        let shape = Shape::read(&[desktop.clone(), neo_desktop::config::app_path(app)], &machine);
        problems.extend(shape.problems.iter().filter(|p| !own.problems.contains(p)).cloned());
        // What the app can do is known only to the app, when it is running.
        let p = prefix(app);
        if let Ok(Value::Array(commands)) = ipc::ask(p, &json!({ "list": "commands" })) {
            let has = |name: &str| commands.iter().any(|c| c.get("name").and_then(Value::as_str) == Some(name));
            for b in &shape.bindings {
                if b.run.name.starts_with(&format!("{p}.")) && !has(&b.run.name) {
                    problems.push(format!("{app}.toml: “{}” runs {}, which {p} does not have", b.written, b.run.name));
                }
            }
            for h in &shape.hooks {
                if h.run.name.starts_with(&format!("{p}.")) && !has(&h.run.name) {
                    problems.push(format!("{app}.toml: the hook on {} runs {}, which {p} does not have", h.on, h.run.name));
                }
            }
        }
    }
    problems.dedup();
    if problems.is_empty() {
        println!("{read} files read; no mistakes.");
        Ok(())
    } else {
        problems.iter().for_each(|p| println!("{p}"));
        Err(format!("{} mistake{} in {read} files", problems.len(), if problems.len() == 1 { "" } else { "s" }))
    }
}

/// The Neo apps `names` name, or, with none, every one made for this system.
fn listings(names: &[&str]) -> Result<Vec<&'static Listing>, String> {
    if names.is_empty() {
        return Ok(catalog::here().collect());
    }
    names.iter().map(|n| catalog::find(n).ok_or_else(|| format!("there is no Neo app called {n}; `neo apps` lists them"))).collect()
}

fn apps() -> Result<(), String> {
    // Every app's release is looked at at once: one at a time is slow.
    let found: Vec<_> = std::thread::scope(|s| {
        let looks: Vec<_> = catalog::here()
            .map(|l| {
                s.spawn(move || {
                    let here = launcher::installed(l);
                    let channel = launcher::channel(l, here.as_ref());
                    (l, channel, launcher::latest(l, channel), here)
                })
            })
            .collect();
        looks.into_iter().map(|t| t.join().expect("a look at a release does not panic")).collect()
    });
    let width = catalog::here().map(|l| l.app.name.len()).max().unwrap_or(0);
    for (l, channel, latest, here) in found {
        let installed = match &here {
            None => "not installed".to_owned(),
            Some(i) => i.record.as_ref().map_or_else(|| "installed, version not known".to_owned(), |r| r.label()),
        };
        let newest = match (&latest, &here) {
            (Err(e), _) => format!("{} channel: {e}", channel.key()),
            (Ok(r), Some(i)) if launcher::is_update(l, i, r, channel) => format!("update: {} ({})", r.label(), channel.key()),
            (Ok(r), _) if !launcher::built_here(l, r) => format!("{}: {}, not built for {} yet", channel.key(), r.label(), update::platform()),
            (Ok(r), Some(_)) => format!("up to date ({}: {})", channel.key(), r.label()),
            (Ok(r), None) => format!("{}: {}", channel.key(), r.label()),
        };
        println!("{:width$}  {installed:32}  {newest}", l.app.name);
    }
    Ok(())
}

/// Installs or updates the apps `names` names. With `fresh` an app that is
/// not here is installed; without, only apps here are updated, and with no
/// names every one of them that has an update.
fn install(names: &[&str], fresh: bool) -> Result<(), String> {
    let mut failed = 0;
    let mut done = 0;
    for l in listings(names)? {
        let here = launcher::installed(l);
        if here.is_none() && !fresh {
            if !names.is_empty() {
                eprintln!("{} is not installed: `neo install {}` installs it", l.app.name, l.short());
                failed += 1;
            }
            continue;
        }
        let channel = launcher::channel(l, here.as_ref());
        let release = match launcher::latest(l, channel) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("{}: {e}", l.app.name);
                failed += 1;
                continue;
            }
        };
        if !launcher::built_here(l, &release) {
            if !names.is_empty() {
                println!("{} {} is not built for {} yet; the release gets it once it is", l.app.name, release.label(), update::platform());
            }
            continue;
        }
        if let Some(i) = &here
            && !launcher::is_update(l, i, &release, channel)
        {
            if !names.is_empty() {
                println!("{} is up to date: {}", l.app.name, release.label());
            }
            continue;
        }
        match launcher::install(l, &release) {
            Ok(r) => {
                done += 1;
                let verb = if here.is_some() { "updated" } else { "installed" };
                println!("{verb} {} to {}", l.app.name, r.label());
                // A copy that is running shows its own Restart button.
                let _ = ipc::ask(l.short(), &json!({ "run": format!("{}.updates.check", l.short()), "args": [] }));
            }
            Err(e) => {
                eprintln!("{}: {e}", l.app.name);
                failed += 1;
            }
        }
    }
    if done == 0 && failed == 0 && names.is_empty() {
        println!("Every installed app is up to date.");
    }
    if failed == 0 { Ok(()) } else { Err(format!("{failed} could not be done")) }
}

/// `neo uninstall` and `neo reinstall`.
fn remove(words: &[&str]) -> Result<(), String> {
    let again = words[0] == "reinstall";
    let with_data = words.contains(&"--data");
    let names: Vec<&str> = words[1..].iter().copied().filter(|w| *w != "--data").collect();
    if names.is_empty() {
        return Err(format!("name the apps to {}: neo {} files", words[0], words[0]));
    }
    let at = neo_xtask::uninstall::Places::here();
    let mut failed = 0;
    for l in listings(&names)? {
        let found = neo_xtask::uninstall::traces(l, &at);
        let result = if again { launcher::reinstall(l, with_data).map(|r| format!("reinstalled {} {}", l.app.name, r.label())) } else { neo_xtask::uninstall::uninstall(l, with_data).map(|gone| if gone.is_empty() { format!("{} is not installed", l.app.name) } else { format!("removed {}", l.app.name) }) };
        match result {
            Ok(said) => {
                for t in found.iter().filter(|t| with_data || t.kind == neo_xtask::uninstall::Kind::App) {
                    println!("  removed {} ({})", t.shown(&at.home), t.what);
                }
                let kept: Vec<_> = found.iter().filter(|t| !with_data && t.kind == neo_xtask::uninstall::Kind::Data).collect();
                if !kept.is_empty() {
                    println!("  kept its settings and data: {} (--data removes them)", kept.iter().map(|t| t.shown(&at.home)).collect::<Vec<_>>().join(", "));
                }
                println!("{said}");
            }
            Err(e) => {
                eprintln!("{}: {e}", l.app.name);
                failed += 1;
            }
        }
    }
    if failed == 0 { Ok(()) } else { Err(format!("{failed} could not be done")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_are_named_short_and_arguments_read_as_json_where_they_can() {
        assert_eq!((prefix("code"), prefix("neo-code"), prefix("code.open"), prefix("recorder.save-replay")), ("code", "code", "code", "recorder"));
        assert_eq!((arg("12"), arg("true"), arg("[1,2]"), arg("src/main.rs"), arg("\"quoted\"")), (json!(12), json!(true), json!([1, 2]), json!("src/main.rs"), json!("\"quoted\"")));
    }
}
