//! Keys and tokens a flow names (`secret = "github"`), kept in the
//! system's keychain and handed only to the node that needs them. They
//! never travel on a wire, and never enter the run log, a model's context,
//! a transcript or the template: whatever is logged is first scrubbed of
//! every secret the runtime handed out.

use std::collections::HashMap;
use std::sync::Mutex;

/// Where secrets are kept: the keychain, or memory in tests.
pub trait Secrets: Send + Sync + 'static {
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    fn set(&self, name: &str, value: &str) -> Result<(), String>;
    fn forget(&self, name: &str) -> Result<(), String>;
}

/// The system's keychain, under the service `neo-flow`.
pub struct Keychain;

const SERVICE: &str = "neo-flow";

fn entry(name: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, name).map_err(|e| format!("the keychain: {e}"))
}

impl Secrets for Keychain {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        match entry(name)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("the keychain: {e}")),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        entry(name)?.set_password(value).map_err(|e| format!("the keychain: {e}"))
    }

    fn forget(&self, name: &str) -> Result<(), String> {
        match entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("the keychain: {e}")),
        }
    }
}

/// Secrets in memory, for tests.
#[derive(Default)]
pub struct InMemory(Mutex<HashMap<String, String>>);

impl InMemory {
    pub fn with(pairs: &[(&str, &str)]) -> Self {
        Self(Mutex::new(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()))
    }
}

impl Secrets for InMemory {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().map_err(|_| "poisoned")?.get(name).cloned())
    }

    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.0.lock().map_err(|_| "poisoned")?.insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    fn forget(&self, name: &str) -> Result<(), String> {
        self.0.lock().map_err(|_| "poisoned")?.remove(name);
        Ok(())
    }
}

/// Whether `name` can name a secret: letters, digits, `-`, `_` and `.`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `text` with every secret in `handed` put out of sight. Secrets shorter
/// than four characters are left, as they would match too much.
///
/// Each secret is looked for as it is and as JSON writes it inside a
/// string (a `"` as `\"`, a `\` as `\\`, and so on), since much of what
/// is written is JSON text.
pub fn scrub(text: &str, handed: &[String]) -> String {
    let mut out = text.to_owned();
    for s in handed.iter().filter(|s| s.len() >= 4) {
        let quoted = serde_json::to_string(s).unwrap_or_default();
        let escaped = quoted.get(1..quoted.len().saturating_sub(1)).unwrap_or_default().to_owned();
        for form in [s.as_str(), escaped.as_str()] {
            if !form.is_empty() && out.contains(form) {
                out = out.replace(form, "[a secret]");
            }
        }
    }
    out
}

/// A JSON value with every secret in `handed` put out of sight, in every
/// string in it.
pub fn scrub_json(v: &serde_json::Value, handed: &[String]) -> serde_json::Value {
    use serde_json::Value;
    if handed.is_empty() {
        return v.clone();
    }
    match v {
        Value::String(s) => Value::String(scrub(s, handed)),
        Value::Array(a) => Value::Array(a.iter().map(|v| scrub_json(v, handed)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (scrub(k, handed), scrub_json(v, handed))).collect()),
        other => other.clone(),
    }
}

/// `neo-flow secret set NAME` and `neo-flow secret forget NAME`: the value
/// is read from standard input (one line), so that it is not in the
/// shell's history or the list of processes.
pub fn cli(args: &[String], store: &dyn Secrets) -> Result<String, String> {
    match args {
        [verb, name] if verb == "set" => {
            if !valid_name(name) {
                return Err(format!("“{name}” can't name a secret: use letters, digits, -, _ and ."));
            }
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                eprint!("The value for {name} (it is not shown), then Enter: ");
            }
            let value = read_hidden()?;
            let value = value.trim_end_matches(['\r', '\n']);
            if value.is_empty() {
                return Err("nothing was given, so nothing was kept".into());
            }
            store.set(name, value)?;
            Ok(format!("Kept {name} in the keychain. A flow that names secret = \"{name}\" can use it once you grant it."))
        }
        [verb, name] if verb == "forget" => {
            store.forget(name)?;
            Ok(format!("Forgot {name}."))
        }
        _ => Err("neo-flow secret set NAME   (the value from standard input)\nneo-flow secret forget NAME".into()),
    }
}

/// A line from standard input, not echoed when it is a terminal.
fn read_hidden() -> Result<String, String> {
    let tty = std::io::IsTerminal::is_terminal(&std::io::stdin());
    let echo = if tty { Echo::off() } else { None };
    let mut line = String::new();
    let got = std::io::stdin().read_line(&mut line).map_err(|e| format!("could not read the value: {e}"));
    if let Some(echo) = echo {
        echo.on();
        eprintln!();
    }
    got.map(|_| line)
}

/// A terminal whose typing isn't shown until [`Echo::on`].
struct Echo {
    #[cfg(windows)]
    mode: u32,
}

impl Echo {
    #[cfg(unix)]
    fn off() -> Option<Echo> {
        let off = std::process::Command::new("stty").arg("-echo").stdin(std::process::Stdio::inherit()).status().is_ok_and(|s| s.success());
        off.then_some(Echo {})
    }

    #[cfg(unix)]
    fn on(self) {
        let _ = std::process::Command::new("stty").arg("echo").stdin(std::process::Stdio::inherit()).status();
    }

    #[cfg(windows)]
    fn off() -> Option<Echo> {
        use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE};
        // SAFETY: the standard input handle and a mode read from it.
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(input, &mut mode) == 0 || SetConsoleMode(input, mode & !ENABLE_ECHO_INPUT) == 0 {
                return None;
            }
            Some(Echo { mode })
        }
    }

    #[cfg(windows)]
    fn on(self) {
        use windows_sys::Win32::System::Console::{GetStdHandle, SetConsoleMode, STD_INPUT_HANDLE};
        // SAFETY: puts back the mode read in off.
        unsafe {
            SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), self.mode);
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn off() -> Option<Echo> {
        None
    }

    #[cfg(not(any(unix, windows)))]
    fn on(self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secrets_are_kept_and_scrubbed() {
        let s = InMemory::default();
        assert_eq!(s.get("gh").unwrap(), None);
        s.set("gh", "ghp_abcdef").unwrap();
        assert_eq!(s.get("gh").unwrap().as_deref(), Some("ghp_abcdef"));
        s.forget("gh").unwrap();
        assert_eq!(s.get("gh").unwrap(), None);
        let handed = vec!["ghp_abcdef".to_owned(), "ab".to_owned()];
        assert_eq!(scrub("token ghp_abcdef ab", &handed), "token [a secret] ab");
        assert_eq!(scrub_json(&json!({ "a": ["x ghp_abcdef"] }), &handed), json!({ "a": ["x [a secret]"] }));
        let odd = vec!["pa\"ss\\word".to_owned()];
        assert_eq!(scrub(&json!({ "a": odd[0] }).to_string(), &odd), r#"{"a":"[a secret]"}"#, "found in JSON text too");
        assert!(valid_name("anthropic") && !valid_name("a b") && !valid_name(""));
    }
}
