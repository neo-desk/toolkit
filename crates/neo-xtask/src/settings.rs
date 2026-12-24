//! Each app's settings as the Neo Installer shows them: what each app
//! reads from its own file, `apps/<program>.toml` in Neo's settings folder,
//! with a label, a line on what it does and the values it takes. Read and
//! written through [`neo_desktop::config::File`], which leaves the rest of
//! the file as it is: rules, hooks, comments and keys not listed here.
//!
//! The lists follow each app's code: a setting an app starts reading is
//! added here too, as an app is to the catalog.

use std::path::Path;

/// What a setting holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// On or off, with its default.
    Flag(bool),
    /// One of these (value as written, as shown), with the default value.
    Choice(&'static [(&'static str, &'static str)], &'static str),
    Number { min: f64, max: f64, step: f64, default: f64 },
    /// Free text, with its default; an empty value takes the key out.
    Text(&'static str),
}

/// One setting of an app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setting {
    /// Where it is in the file: `["editor", "tabSize"]`.
    pub key: &'static [&'static str],
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
}

/// A setting's value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Flag(bool),
    Text(String),
    Number(f64),
}

const fn flag(key: &'static [&'static str], label: &'static str, help: &'static str, default: bool) -> Setting {
    Setting { key, label, help, kind: Kind::Flag(default) }
}

const fn choice(key: &'static [&'static str], label: &'static str, help: &'static str, options: &'static [(&'static str, &'static str)], default: &'static str) -> Setting {
    Setting { key, label, help, kind: Kind::Choice(options, default) }
}

const fn number(key: &'static [&'static str], label: &'static str, help: &'static str, min: f64, max: f64, step: f64, default: f64) -> Setting {
    Setting { key, label, help, kind: Kind::Number { min, max, step, default } }
}

const fn text(key: &'static [&'static str], label: &'static str, help: &'static str, default: &'static str) -> Setting {
    Setting { key, label, help, kind: Kind::Text(default) }
}

/// What every app has.
const SHARED: &[Setting] = &[
    choice(&["updates", "channel"], "Updates from", "Stable releases, or nightly builds of what is newest.", &[("stable", "Stable"), ("nightly", "Nightly")], "stable"),
    flag(&["updates", "auto"], "Install updates by itself", "An update that is found is installed the next time the app starts.", true),
    flag(&["glass"], "Glass window", "See-through, when the desktop's windows are glass.", true),
];

const SHELL: &[Setting] = &[flag(&["updates", "restart"], "Restart by itself after an update", "Installs an update as soon as it is found and starts NeoShell again, so that it is never left on an older version.", false)];

const LAUNCHER: &[Setting] = &[flag(&["launch-at-startup"], "Start at login", "So that its shortcut works after the computer starts.", true)];

const FILES: &[Setting] = &[choice(&["view"], "Folders open as", "How a folder is shown when it has no view of its own.", &[("list", "List"), ("compact", "Compact"), ("grid", "Grid")], "list")];

const RECORDER: &[Setting] = &[
    flag(&["launch-at-startup"], "Start at login", "So that its shortcut works after the computer starts.", true),
    text(&["audio-input"], "Microphone", "The name of the input to record from; empty for the system's own.", ""),
    text(&["audio-output"], "Sound recorded from", "The name of the output whose sound is recorded; empty for the system's own.", ""),
];

const APOLLO: &[Setting] = &[
    flag(&["remember-conversations"], "Remember conversations", "Keeps your questions and its answers in its memory.", true),
    flag(&["read-automatically"], "Read folders by itself", "Reads its folders when it starts and as they change.", true),
    flag(&["look-ahead"], "Look at every photo and video ahead", "Describes each one up front, rather than when it is asked about.", false),
    flag(&["warnings"], "Warn when running low", "Says through NeoShell when memory or disk space runs low.", true),
    flag(&["background"], "Keep running when closed", "Stays running, hidden, when its window is closed.", true),
    number(&["stay-unlocked-minutes"], "Stay unlocked for (minutes)", "How long its memory stays open after you unlock it; 0 is until it quits.", 0.0, 100000.0, 5.0, 15.0),
    text(&["models", "chat"], "Model that answers", "The model that answers questions.", "gemma3:1b"),
    text(&["models", "vision"], "Model that sees", "The model that describes pictures.", "gemma3:4b"),
    text(&["models", "embed"], "Model that finds", "The model that finds what matches a question.", "nomic-embed-text"),
    choice(&["models", "hear"], "Speech to text", "The model that writes down what is said in videos and audio.", &[("base", "Base"), ("small", "Small"), ("turbo", "Turbo"), ("turbo-full", "Turbo, full")], "turbo"),
    text(&["servers", "local"], "Model server on this computer", "Where the models on this computer are served.", "http://127.0.0.1:11434"),
    text(&["servers", "remote"], "Model server elsewhere", "Another computer's model server; empty for none.", ""),
    flag(&["servers", "chat-remote"], "Answer on the other server", "Runs the model that answers on the server elsewhere.", false),
    flag(&["servers", "vision-remote"], "See on the other server", "Runs the model that sees on the server elsewhere.", false),
    flag(&["servers", "embed-remote"], "Find on the other server", "Runs the model that finds on the server elsewhere.", false),
];

const CODE: &[Setting] = &[
    choice(&["editor", "keymap"], "Editing keys", "How keys edit text.", &[("vim", "Vim"), ("helix", "Helix"), ("standard", "Standard")], "vim"),
    number(&["editor", "fontSize"], "Font size", "The size of the text in the editor.", 6.0, 72.0, 1.0, 14.0),
    number(&["editor", "tabSize"], "Tab width", "How many spaces a tab is.", 1.0, 16.0, 1.0, 4.0),
    choice(&["workbench", "colorTheme"], "Light or dark", "Or whatever the system is.", &[("system", "System"), ("dark", "Dark"), ("light", "Light")], "system"),
    choice(&["editor", "colorScheme"], "Syntax colours", "The colours code is shown in.", &[("meadow", "Meadow"), ("monokai", "Monokai")], "meadow"),
    flag(&["editor", "hover", "enabled"], "Show info on hover", "Says what a word is when the mouse rests on it.", true),
    number(&["editor", "hover", "delay"], "Hover wait (ms)", "How long the mouse rests on a word first.", 0.0, 10000.0, 50.0, 350.0),
    flag(&["editor", "codeLens"], "Actions above functions", "Shows the language server's actions above functions.", true),
    flag(&["window", "restoreWorkspace"], "Reopen files", "Opens the files that were open in a folder when it is opened again.", true),
];

/// The settings of the app whose program is `bin`: those every app has,
/// then its own.
pub fn of(bin: &str) -> Vec<Setting> {
    let own: &[Setting] = match bin {
        "neo-shell" => SHELL,
        "neo-launcher" => LAUNCHER,
        "neo-files" => FILES,
        "neo-recorder" => RECORDER,
        "neo-apollo" => APOLLO,
        "neo-code" => CODE,
        _ => &[],
    };
    SHARED.iter().chain(own).copied().collect()
}

/// Other names the apps take for a choice, as their own code reads them.
fn alias(value: &str) -> &str {
    match value {
        "plain" | "default" => "standard",
        "auto" => "system",
        v => v,
    }
}

/// The value of `s` in the file at `path`: its default where the file
/// does not say, or says something the setting cannot take.
pub fn read_in(path: &Path, s: &Setting) -> Value {
    let file = neo_desktop::config::File::open(path.to_path_buf());
    match s.kind {
        Kind::Flag(d) => Value::Flag(file.flag(s.key).unwrap_or(d)),
        Kind::Choice(options, d) => {
            let said = file.text(s.key).map(|t| alias(&t.trim().to_ascii_lowercase()).to_owned());
            Value::Text(said.filter(|t| options.iter().any(|(v, _)| v == t)).unwrap_or_else(|| d.to_owned()))
        }
        Kind::Number { min, max, default, .. } => Value::Number(file.number(s.key).map_or(default, |n| n.clamp(min, max))),
        Kind::Text(d) => Value::Text(file.text(s.key).unwrap_or(d).to_owned()),
    }
}

/// Writes `v` as the value of `s` in the file at `path`, leaving the rest
/// of the file as it is.
pub fn write_in(path: &Path, s: &Setting, v: &Value) -> Result<(), String> {
    let mut file = neo_desktop::config::File::open(path.to_path_buf());
    match (s.kind, v) {
        (Kind::Flag(_), Value::Flag(on)) => file.set(s.key, *on),
        (Kind::Choice(options, _), Value::Text(t)) if options.iter().any(|(o, _)| o == t) => file.set(s.key, t.as_str()),
        (Kind::Number { min, max, step, .. }, Value::Number(n)) => {
            let n = n.clamp(min, max);
            if step.fract() == 0.0 && n.fract() == 0.0 { file.set(s.key, n as i64) } else { file.set(s.key, n) }
        }
        (Kind::Text(_), Value::Text(t)) if t.trim().is_empty() => file.remove(s.key),
        (Kind::Text(_), Value::Text(t)) => file.set(s.key, t.trim()),
        _ => return Err(format!("{} cannot be set to that", s.label)),
    }
    file.save().map_err(|e| format!("could not save {}: {e}", path.display()))
}

/// The value of `s` for the app whose program is `bin`.
pub fn read(bin: &str, s: &Setting) -> Value {
    read_in(&neo_desktop::config::app_path(bin), s)
}

/// Writes the value of `s` for the app whose program is `bin`; a running
/// copy of the app takes it up within a second or so.
pub fn write(bin: &str, s: &Setting, v: &Value) -> Result<(), String> {
    write_in(&neo_desktop::config::app_path(bin), s, v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog;

    #[test]
    fn every_app_has_the_shared_three_first() {
        for l in catalog::ALL {
            let all = of(l.app.bin);
            assert_eq!(all.iter().take(3).map(|s| s.key).collect::<Vec<_>>(), [&["updates", "channel"][..], &["updates", "auto"], &["glass"]], "{}", l.app.bin);
            let mut keys: Vec<_> = all.iter().map(|s| s.key).collect();
            keys.dedup();
            assert_eq!(keys.len(), all.len(), "no key twice in {}", l.app.bin);
        }
    }

    #[test]
    fn shell_offers_restart_after_update() {
        let s = of("neo-shell").into_iter().find(|s| s.key == ["updates", "restart"]).expect("listed");
        assert_eq!(s.kind, Kind::Flag(false), "off unless chosen");
        assert!(!of("neo-files").iter().any(|s| s.key == ["updates", "restart"]));
    }

    #[test]
    fn values_are_read_with_defaults_and_written_without_touching_the_rest() {
        let dir = std::env::temp_dir().join(format!("neo-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("neo-code.toml");
        let find = |key: &[&str]| of("neo-code").into_iter().find(|s| s.key == key).unwrap();
        let (keymap, size, hover, theme, tab) = (find(&["editor", "keymap"]), find(&["editor", "fontSize"]), find(&["editor", "hover", "enabled"]), find(&["workbench", "colorTheme"]), find(&["editor", "tabSize"]));

        // A file that is not there: the defaults.
        assert_eq!((read_in(&path, &keymap), read_in(&path, &size)), (Value::Text("vim".into()), Value::Number(14.0)));

        std::fs::write(&path, "# mine\n[editor]\nkeymap = \"plain\"\nfontSize = 500\ntabSize = \"wide\"\n\n[workbench]\ncolorTheme = \"auto\"\n\n[[rule]]\nwhen = { path = \"*.md\" }\nset = { \"editor.fontSize\" = 16 }\n").unwrap();
        assert_eq!(read_in(&path, &keymap), Value::Text("standard".into()), "an alias the app takes");
        assert_eq!(read_in(&path, &theme), Value::Text("system".into()));
        assert_eq!(read_in(&path, &size), Value::Number(72.0), "too big is the most it takes");
        assert_eq!(read_in(&path, &tab), Value::Number(4.0), "the wrong kind of value is the default");

        write_in(&path, &size, &Value::Number(18.0)).unwrap();
        write_in(&path, &hover, &Value::Flag(false)).unwrap();
        assert!(write_in(&path, &keymap, &Value::Text("emacs".into())).is_err(), "not one of its choices");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# mine") && text.contains("[[rule]]") && text.contains("keymap = \"plain\""), "the rest is left: {text}");
        assert!(text.contains("fontSize = 18") && !text.contains("18.0"), "a whole number is written as one: {text}");
        assert_eq!((read_in(&path, &size), read_in(&path, &hover)), (Value::Number(18.0), Value::Flag(false)));

        let mic = of("neo-recorder").into_iter().find(|s| s.key == ["audio-input"]).unwrap();
        let rec = dir.join("neo-recorder.toml");
        write_in(&rec, &mic, &Value::Text("USB Mic".into())).unwrap();
        assert_eq!(read_in(&rec, &mic), Value::Text("USB Mic".into()));
        write_in(&rec, &mic, &Value::Text("  ".into())).unwrap();
        assert!(!std::fs::read_to_string(&rec).unwrap().contains("audio-input"), "empty takes the key out");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
