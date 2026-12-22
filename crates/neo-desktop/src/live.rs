//! An app's settings as behaviors: read again when a file changes, with
//! the `[when.*]` blocks that hold on this machine and the `[[rule]]`s
//! that hold of what the app says is true now (the open file's path, the
//! mode) laid over them.
//!
//! ```no_run
//! # use neo::frp::{Behavior, Event};
//! # use neo_desktop::live::{Known, KnownExt, Live};
//! # use std::time::Duration;
//! let live = Live::new("neo-code", &Event::every(Duration::from_secs(1)));
//! let known: Behavior<Known> = Behavior::constant(Known::new().with("path", "README.md"));
//! // `[[rule]] when = { path = "*.md" } set = { editor.wrap = true }` holds:
//! let wrap = live.setting("editor.wrap", &known).map(|v| v.and_then(|v| v.as_bool()).unwrap_or(false));
//! ```

use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use neo::frp::{Behavior, Event, Mut};
use serde_json::{Map, Value};

use crate::config::{self, File};
use crate::control::shape::Machine;
use crate::control::Shape;

/// What an app says is true now, which rules are matched against: `path`,
/// `mode` and so on, as rules name them in `when`.
pub type Known = Map<String, Value>;

/// Builds a [`Known`] one fact at a time.
pub trait KnownExt {
    fn with(self, name: &str, value: impl Into<Value>) -> Self;
}

impl KnownExt for Known {
    fn with(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.insert(name.to_owned(), value.into());
        self
    }
}

struct Read {
    shape: Rc<Shape>,
    file: Rc<File>,
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
}

impl Read {
    fn now(desktop: &PathBuf, own: &PathBuf) -> Self {
        let shape = Shape::read(&[desktop.clone(), own.clone()], &Machine::this());
        let mut files = shape.files.clone();
        let own = own.clone();
        if !files.contains(&own) {
            files.push(own.clone());
        }
        let stamps = files.into_iter().map(|f| {
            let m = config::modified(&f);
            (f, m)
        });
        Self { stamps: stamps.collect(), file: Rc::new(File::open(own)), shape: Rc::new(shape) }
    }

    fn changed(&self) -> bool {
        self.stamps.iter().any(|(f, m)| config::modified(f) != *m)
    }
}

/// One app's settings, kept up to date.
#[derive(Clone)]
pub struct Live {
    read: Mut<Read>,
}

impl Live {
    /// Reads `app`'s settings now, and again at each `poll` on which one of
    /// its files (the desktop's, its own, what they include) has changed.
    pub fn new(app: &str, poll: &Event<()>) -> Self {
        Self::at(config::desktop_path(), config::app_path(app), poll)
    }

    /// The same, from the desktop's file and an app's file where they are.
    pub fn at(desktop: PathBuf, own: PathBuf, poll: &Event<()>) -> Self {
        let read = Mut::new(Read::now(&desktop, &own));
        read.on(poll, move |r, ()| {
            if !r.changed() {
                return false;
            }
            *r = Read::now(&desktop, &own);
            true
        });
        Self { read }
    }

    /// Everything the files add up to: keys, rules, hooks, problems.
    pub fn shape(&self) -> Behavior<Rc<Shape>> {
        self.read.map(|r| r.shape.clone())
    }

    /// A setting by dotted name, after `[when.*]` blocks and the rules that
    /// hold of `known`.
    pub fn setting(&self, name: &str, known: &Behavior<Known>) -> Behavior<Option<Value>> {
        let name = name.to_owned();
        self.read.map_with(known, move |r, k| r.shape.setting(&name, &k)).cached()
    }

    /// The app's own settings file, read with the `[when.*]` blocks and the
    /// rules that hold of `known` laid over it: what every setting an app
    /// reads from its file is, once rules apply.
    pub fn file(&self, known: &Behavior<Known>) -> Behavior<File> {
        self.read.map_with(known, |r, k| (*r.file).clone().laid_over(r.shape.over(&k))).cached()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo::frp::Sink;

    #[test]
    fn rules_and_this_machines_blocks_are_laid_over_the_file() {
        let dir = std::env::temp_dir().join(format!("neo-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (desktop, own) = (dir.join("neo.toml"), dir.join("app.toml"));
        let host = Machine::this().host;
        std::fs::write(&desktop, "").unwrap();
        std::fs::write(
            &own,
            format!("[editor]\nwrap = false\nfontSize = 12\n\n[[rule]]\nwhen = {{ path = \"*.md\" }}\nset = {{ editor.wrap = true }}\n\n[when.host.\"{host}\"]\neditor.fontSize = 15\n"),
        )
        .unwrap();

        let poll = Sink::new();
        let live = Live::at(desktop, own.clone(), &poll.event());
        let path = Sink::new();
        let known = path.event().map(|p: String| Known::new().with("path", p)).hold(Known::new().with("path", "main.rs"));
        let file = live.file(&known);
        let wrap = live.setting("editor.wrap", &known);

        // On this machine, its block wins; the rule holds only for Markdown.
        assert_eq!(file.sample().number(&["editor", "fontSize"]), Some(15.0));
        assert_eq!(file.sample().flag(&["editor", "wrap"]), Some(false));
        path.send("README.md".to_owned());
        assert_eq!(file.sample().flag(&["editor", "wrap"]), Some(true));
        assert_eq!(wrap.sample(), Some(Value::Bool(true)));

        // A change to the file is read at the next poll, and only then.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&own, "[editor]\nfontSize = 20\n").unwrap();
        let v = file.version();
        assert_eq!(file.sample().number(&["editor", "fontSize"]), Some(15.0));
        poll.send(());
        assert!(file.version() > v);
        assert_eq!(file.sample().number(&["editor", "fontSize"]), Some(20.0));
        let v = file.version();
        poll.send(());
        assert_eq!(file.version(), v, "nothing changed, so nothing is read");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
