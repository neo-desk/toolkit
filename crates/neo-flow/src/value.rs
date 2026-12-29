//! What travels on a wire: a JSON value and where it came from.

use serde_json::{Value, json};

/// Whether a value can be trusted to steer what a flow does: typed by the
/// user (a template's constant, a parameter, a timer's tick), or read from
/// somewhere anyone could have written (an app's event, a command's answer,
/// a program's output). Anything worked out from an untrusted value is
/// untrusted too. Phase 3 checks this where a value reaches an outward
/// command; for now it is carried and logged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trust {
    Trusted,
    /// Where it came from: `recorder.screenshot-saved`, `program namer`.
    Untrusted(String),
}

impl Trust {
    /// The trust of something made from both.
    pub fn and(&self, other: &Trust) -> Trust {
        match (self, other) {
            (Trust::Untrusted(a), _) => Trust::Untrusted(a.clone()),
            (_, Trust::Untrusted(b)) => Trust::Untrusted(b.clone()),
            _ => Trust::Trusted,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Trust::Trusted => json!("trusted"),
            Trust::Untrusted(from) => json!({ "untrusted": from }),
        }
    }

    pub fn from_json(v: &Value) -> Trust {
        match v.get("untrusted").and_then(Value::as_str) {
            Some(from) => Trust::Untrusted(from.to_owned()),
            None => Trust::Trusted,
        }
    }
}

/// A value on a wire.
#[derive(Clone, Debug, PartialEq)]
pub struct V {
    pub data: Value,
    pub trust: Trust,
}

impl V {
    pub fn trusted(data: Value) -> Self {
        Self { data, trust: Trust::Trusted }
    }

    pub fn untrusted(data: Value, from: impl Into<String>) -> Self {
        Self { data, trust: Trust::Untrusted(from.into()) }
    }

    /// Made from `self`, so as trusted as it.
    pub fn derive(&self, data: Value) -> Self {
        Self { data, trust: self.trust.clone() }
    }

    pub fn to_json(&self) -> Value {
        json!({ "value": self.data, "trust": self.trust.to_json() })
    }

    pub fn from_json(v: &Value) -> Self {
        Self { data: v.get("value").cloned().unwrap_or(Value::Null), trust: Trust::from_json(v.get("trust").unwrap_or(&Value::Null)) }
    }
}

/// The trust of a value made from all of these.
pub fn trust_of<'a>(vs: impl IntoIterator<Item = &'a V>) -> Trust {
    vs.into_iter().fold(Trust::Trusted, |t, v| t.and(&v.trust))
}

/// `a.b.0`: a field of a record, or an item of a list, by path.
pub fn pick<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() || path == "." {
        return Some(v);
    }
    path.split('.').try_fold(v, |v, key| match v {
        Value::Object(m) => m.get(key),
        Value::Array(a) => key.parse::<usize>().ok().and_then(|i| a.get(i)),
        _ => None,
    })
}

/// `Lap {number}: {seconds}`: each `{path}` filled from `v`; a string goes
/// in as it is, anything else as JSON. `{{` is a brace.
pub fn fill(template: &str, v: &Value) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let c = rest.as_bytes()[i];
        if rest[i + 1..].starts_with(c as char) {
            out.push(c as char);
            rest = &rest[i + 2..];
            continue;
        }
        if c == b'}' {
            out.push('}');
            rest = &rest[i + 1..];
            continue;
        }
        match rest[i + 1..].find('}') {
            Some(j) => {
                let path = rest[i + 1..i + 1 + j].trim();
                match pick(v, path) {
                    Some(Value::String(s)) => out.push_str(s),
                    Some(Value::Null) | None => {}
                    Some(other) => out.push_str(&other.to_string()),
                }
                rest = &rest[i + 2 + j..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_spreads_to_what_is_made_from_it() {
        let a = V::trusted(json!(1));
        let b = V::untrusted(json!(2), "mail");
        assert_eq!(trust_of([&a, &a]), Trust::Trusted);
        assert_eq!(trust_of([&a, &b]), Trust::Untrusted("mail".into()));
        assert_eq!(V::from_json(&b.to_json()), b);
        assert_eq!(V::from_json(&a.to_json()), a);
    }

    #[test]
    fn fields_are_picked_and_filled_in() {
        let v = json!({ "path": "/a.png", "size": { "w": 3 }, "tags": ["x", "y"] });
        assert_eq!(pick(&v, "size.w"), Some(&json!(3)));
        assert_eq!(pick(&v, "tags.1"), Some(&json!("y")));
        assert_eq!(pick(&v, "nope"), None);
        assert_eq!(pick(&v, ""), Some(&v));
        assert_eq!(fill("{path} is {size.w} wide {{ok}} {missing}.", &v), "/a.png is 3 wide {ok} .");
        assert_eq!(fill("unclosed {path", &v), "unclosed {path");
    }
}
