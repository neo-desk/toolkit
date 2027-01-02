//! What a command takes and gives, and what an event carries, as types the
//! `neo` command line, Neo Flow's editor, MCP (as JSON Schema) and, later,
//! Idyll can all read.
//!
//! A signature is written as a list of named parameters, a `?` after a
//! name making it optional:
//!
//! ```text
//! path: path, line?: integer
//! scheme: auto|light|dark
//! paths: list path, into?: path
//! area: {x: number, y: number, width: number, height: number}
//! ```
//!
//! The types are `unit`, `bool`, `number`, `integer`, `text`, `path`,
//! `url`, `time`, `image`, `file`, `json` and `any`; `list T` is a list of
//! them, `{a: T, b?: T}` a record, and words joined by `|` one of those
//! words. `path`, `image` and `file` are kept apart from `text` because
//! what a flow may touch is checked by them.

use std::fmt;

use serde_json::{Map, Value, json};

/// A type of value on a command's argument or result, or an event's field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    /// Nothing: a command that gives nothing back.
    Unit,
    Bool,
    Number,
    /// A whole number.
    Integer,
    Text,
    /// A file or folder on this computer.
    Path,
    Url,
    /// A moment: `2026-12-29T17:05:00Z`, or seconds since 1970.
    Time,
    /// A picture's file.
    Image,
    /// Any file, by its path.
    File,
    /// Any JSON value, taken as it is.
    Json,
    /// Anything: what an event's untyped field carries.
    Any,
    List(Box<Type>),
    Record(Vec<Param>),
    /// One of these words.
    OneOf(Vec<String>),
}

/// A named argument of a command, or a field of an event or a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub optional: bool,
    /// Whether it says who or what an outward command reaches (a
    /// recipient, a path, a URL, an amount), so that a value anyone could
    /// have written needs a person's yes to go in it. Every argument is
    /// one unless its signature marks it with `~`, as the text of a
    /// message: `to: text, ~body?: text`.
    pub target: bool,
}

impl Param {
    pub fn new(name: impl Into<String>, ty: Type, optional: bool) -> Self {
        Self { name: name.into(), ty, optional, target: true }
    }
}

/// What running a command does, for what a flow may do without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Effect {
    /// Only looks: reads, lists, measures.
    Read,
    /// Changes something on this computer that can be put back: opens,
    /// moves, renames, sets a setting, records.
    Change,
    /// Reaches other people or can't be undone: sends, posts, deletes for
    /// good, pays.
    Outward,
}

impl Effect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Change => "change",
            Self::Outward => "outward",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Self::Read),
            "change" => Some(Self::Change),
            "outward" => Some(Self::Outward),
            _ => None,
        }
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Reads a list of parameters: `path: path, line?: integer`. Empty text is
/// no parameters.
pub fn parse_params(text: &str) -> Result<Vec<Param>, String> {
    let mut p = Parser::new(text);
    let params = p.params(None)?;
    p.end()?;
    Ok(params)
}

/// Reads one type: `list path`, `{x: number}`, `auto|light|dark`.
pub fn parse_type(text: &str) -> Result<Type, String> {
    let mut p = Parser::new(text);
    let t = p.ty()?;
    p.end()?;
    Ok(t)
}

/// Reads an event's fields: `path, language`, each name with a type or
/// without one, which is then `any`.
pub fn parse_fields(text: &str) -> Result<Vec<Param>, String> {
    let mut out = vec![];
    for part in split_top(text) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part.contains(':') {
            out.extend(parse_params(part)?);
        } else {
            let mut p = Parser::new(part);
            let name = p.name()?;
            let optional = p.eat('?');
            p.end()?;
            out.push(Param::new(name, Type::Any, optional));
        }
    }
    Ok(out)
}

/// Splits at the commas that are not inside braces.
fn split_top(text: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, vec![]);
    for (i, c) in text.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// How the parameters read for people, as `neo` has always shown them:
/// `PATH [LINE]`, `auto|light|dark`.
pub fn usage(params: &[Param]) -> String {
    params
        .iter()
        .map(|p| {
            let word = match &p.ty {
                Type::OneOf(words) => words.join("|"),
                Type::Bool => "true|false".to_owned(),
                _ => p.name.to_uppercase().replace('-', "_"),
            };
            if p.optional { format!("[{word}]") } else { word }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The JSON Schema of an object with these parameters as its properties,
/// as an MCP tool's input is described.
pub fn object_schema(params: &[Param]) -> Value {
    let properties: Map<String, Value> = params.iter().map(|p| (p.name.clone(), p.ty.json_schema())).collect();
    let required: Vec<&str> = params.iter().filter(|p| !p.optional).map(|p| p.name.as_str()).collect();
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

/// The written form of a list of parameters: `path: path, line?: integer`.
pub fn write_params(params: &[Param]) -> String {
    params.iter().map(Param::to_string).collect::<Vec<_>>().join(", ")
}

impl fmt::Display for Param {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}{}: {}", if self.target { "" } else { "~" }, self.name, if self.optional { "?" } else { "" }, self.ty)
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(t) => match **t {
                Type::OneOf(_) => write!(f, "list ({t})"),
                _ => write!(f, "list {t}"),
            },
            Self::Record(fields) => write!(f, "{{{}}}", write_params(fields)),
            Self::OneOf(words) => f.write_str(&words.join("|")),
            other => f.write_str(other.word()),
        }
    }
}

const WORDS: [(&str, Type); 12] = [
    ("unit", Type::Unit),
    ("bool", Type::Bool),
    ("number", Type::Number),
    ("integer", Type::Integer),
    ("text", Type::Text),
    ("path", Type::Path),
    ("url", Type::Url),
    ("time", Type::Time),
    ("image", Type::Image),
    ("file", Type::File),
    ("json", Type::Json),
    ("any", Type::Any),
];

impl Type {
    fn word(&self) -> &'static str {
        WORDS.iter().find(|(_, t)| t == self).map_or("?", |(w, _)| w)
    }

    /// What it is, for people: `a number`, `one of auto, light or dark`.
    pub fn describe(&self) -> String {
        match self {
            Self::Unit => "nothing".into(),
            Self::Bool => "true or false".into(),
            Self::Number => "a number".into(),
            Self::Integer => "a whole number".into(),
            Self::Text => "text".into(),
            Self::Path => "a path".into(),
            Self::Url => "a web address (with its scheme, such as https://)".into(),
            Self::Time => "a time, such as 2026-12-29T17:05:00Z".into(),
            Self::Image => "a picture's path".into(),
            Self::File => "a file's path".into(),
            Self::Json | Self::Any => "any value".into(),
            Self::List(t) => format!("a list of {}", t.describe()),
            Self::Record(fields) => format!("a record of {}", fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ")),
            Self::OneOf(words) => match words.split_last() {
                Some((last, [])) => last.clone(),
                Some((last, rest)) => format!("one of {} or {last}", rest.join(", ")),
                None => "nothing".into(),
            },
        }
    }

    /// Its JSON Schema.
    pub fn json_schema(&self) -> Value {
        match self {
            Self::Unit => json!({ "type": "null" }),
            Self::Bool => json!({ "type": "boolean" }),
            Self::Number => json!({ "type": "number" }),
            Self::Integer => json!({ "type": "integer" }),
            Self::Text => json!({ "type": "string" }),
            Self::Path | Self::Image | Self::File => json!({ "type": "string", "x-neo-type": self.word() }),
            Self::Url => json!({ "type": "string", "format": "uri" }),
            Self::Time => json!({ "type": ["string", "number"], "x-neo-type": "time" }),
            Self::Json | Self::Any => json!({}),
            Self::List(t) => json!({ "type": "array", "items": t.json_schema() }),
            Self::Record(fields) => object_schema(fields),
            Self::OneOf(words) => json!({ "type": "string", "enum": words }),
        }
    }

    /// The value taken as this type, or what it should have been. Lenient
    /// where the command line gives text: `"7"` is a number, `"on"` true,
    /// and a lone value a list of one.
    pub fn coerce(&self, v: &Value) -> Result<Value, String> {
        let shown = || match v {
            Value::String(s) => format!("“{s}”"),
            other => other.to_string(),
        };
        let wrong = || Err(format!("{}, not {}", self.describe(), shown()));
        match (self, v) {
            (Self::Unit, _) => Ok(Value::Null),
            (Self::Json | Self::Any, _) => Ok(v.clone()),
            (Self::Bool, Value::Bool(_)) => Ok(v.clone()),
            (Self::Bool, Value::String(s)) => match s.to_ascii_lowercase().as_str() {
                "true" | "on" | "yes" | "1" => Ok(Value::Bool(true)),
                "false" | "off" | "no" | "0" => Ok(Value::Bool(false)),
                _ => wrong(),
            },
            (Self::Bool, Value::Number(n)) => Ok(Value::Bool(n.as_f64() != Some(0.0))),
            (Self::Number, Value::Number(_)) => Ok(v.clone()),
            (Self::Number, Value::String(s)) => match s.trim().parse::<f64>() {
                Ok(n) if n.is_finite() => Ok(json!(n)),
                _ => wrong(),
            },
            (Self::Integer, Value::Number(n)) if n.is_i64() || n.is_u64() => Ok(v.clone()),
            (Self::Integer, Value::Number(n)) => match n.as_f64() {
                Some(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Ok(json!(f as i64)),
                _ => wrong(),
            },
            (Self::Integer, Value::String(s)) => s.trim().parse::<i64>().map(|n| json!(n)).or_else(|_| wrong()),
            (Self::Text, Value::String(_)) => Ok(v.clone()),
            (Self::Text, Value::Number(_) | Value::Bool(_)) => Ok(Value::String(v.to_string())),
            (Self::Path | Self::Image | Self::File, Value::String(s)) if !s.trim().is_empty() => Ok(v.clone()),
            (Self::Url, Value::String(s)) if is_url(s) => Ok(v.clone()),
            (Self::Time, Value::Number(_)) => Ok(v.clone()),
            (Self::Time, Value::String(s)) if is_time(s) => Ok(v.clone()),
            (Self::List(t), Value::Array(items)) => items
                .iter()
                .enumerate()
                .map(|(i, item)| t.coerce(item).map_err(|e| format!("a list of {}, but item {} is not: it should be {e}", t.describe(), i + 1)))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array),
            (Self::List(t), Value::Null) => Err(format!("a list of {}, not nothing", t.describe())),
            (Self::List(t), one) => Ok(Value::Array(vec![t.coerce(one)?])),
            (Self::Record(fields), Value::Object(m)) => {
                if let Some(extra) = m.keys().find(|k| !fields.iter().any(|f| &f.name == *k)) {
                    return Err(format!("{}, which has no field “{extra}”", self.describe()));
                }
                let mut out = Map::new();
                for f in fields {
                    match m.get(f.name.as_str()).filter(|v| !v.is_null()) {
                        Some(v) => {
                            out.insert(f.name.clone(), f.ty.coerce(v).map_err(|e| format!("{}, but its {} should be {e}", self.describe(), f.name))?);
                        }
                        None if f.optional => {}
                        None => return Err(format!("{}, but its {} is missing", self.describe(), f.name)),
                    }
                }
                Ok(Value::Object(out))
            }
            (Self::OneOf(words), Value::String(s)) if words.iter().any(|w| w == s) => Ok(v.clone()),
            // `Dark` is `dark`, given back as the word the command takes.
            (Self::OneOf(words), Value::String(s)) if words.iter().any(|w| w.eq_ignore_ascii_case(s.trim())) => Ok(Value::String(words.iter().find(|w| w.eq_ignore_ascii_case(s.trim())).cloned().unwrap_or_default())),
            (Self::OneOf(words), Value::Number(_) | Value::Bool(_)) if words.contains(&v.to_string()) => Ok(Value::String(v.to_string())),
            _ => wrong(),
        }
    }
}

/// `https://…`, `mailto:…`, `file:///…`: a scheme of letters and a colon.
fn is_url(s: &str) -> bool {
    match s.split_once(':') {
        Some((scheme, rest)) => !rest.is_empty() && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)),
        None => false,
    }
}

/// `2026-12-29`, `2026-12-29T17:05:00Z` and the like: a date first.
fn is_time(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 10 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[5..7].iter().all(u8::is_ascii_digit) && b[7] == b'-' && b[8..10].iter().all(u8::is_ascii_digit)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, at: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn skip_space(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start().len();
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_space();
        self.rest().chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn fail<T>(&self, what: &str) -> Result<T, String> {
        let near = self.rest();
        Err(if near.is_empty() { format!("in “{}”: {what} at the end", self.text) } else { format!("in “{}”: {what} at “{near}”", self.text) })
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.eat(c) { Ok(()) } else { self.fail(&format!("expected “{c}”")) }
    }

    fn end(&mut self) -> Result<(), String> {
        if self.peek().is_none() { Ok(()) } else { self.fail("unexpected text") }
    }

    /// A name or a word: letters, digits, `_`, `-`, `.` and `#`.
    fn name(&mut self) -> Result<String, String> {
        self.skip_space();
        let rest = self.rest();
        let len = rest.find(|c: char| !(c.is_alphanumeric() || "_-.#".contains(c))).unwrap_or(rest.len());
        if len == 0 {
            return self.fail("expected a name");
        }
        self.at += len;
        Ok(rest[..len].to_owned())
    }

    /// Parameters up to `close`, or to the end.
    fn params(&mut self, close: Option<char>) -> Result<Vec<Param>, String> {
        let mut out: Vec<Param> = vec![];
        loop {
            match (self.peek(), close) {
                (None, None) => return Ok(out),
                (Some(c), Some(want)) if c == want => return Ok(out),
                (None, Some(want)) => return self.fail(&format!("expected “{want}”")),
                _ => {}
            }
            self.skip_space();
            let plain = self.eat('~');
            let name = self.name()?;
            if out.iter().any(|p| p.name == name) {
                return self.fail(&format!("“{name}” is named twice"));
            }
            let optional = self.eat('?');
            self.expect(':')?;
            let ty = self.ty()?;
            out.push(Param { name, ty, optional, target: !plain });
            if !self.eat(',') {
                return match (self.peek(), close) {
                    (None, None) => Ok(out),
                    (Some(c), Some(want)) if c == want => Ok(out),
                    (None, Some(want)) => self.fail(&format!("expected “{want}”")),
                    _ => self.fail("expected “,”"),
                };
            }
        }
    }

    /// A type, with `|` joining words into a one-of.
    fn ty(&mut self) -> Result<Type, String> {
        let first = self.primary()?;
        if self.peek() != Some('|') {
            return match first {
                Primary::Type(t) => Ok(t),
                Primary::Word(w) => self.fail(&format!("“{w}” is not a type (unit, bool, number, integer, text, path, url, time, image, file, json, any, list T, {{…}} or words joined by |)")),
            };
        }
        let mut words = vec![first.as_word()];
        while self.eat('|') {
            let at = self.at;
            let w = self.name()?;
            if words.contains(&w) {
                self.at = at;
                return self.fail(&format!("“{w}” is there twice"));
            }
            words.push(w);
        }
        Ok(Type::OneOf(words))
    }

    fn primary(&mut self) -> Result<Primary, String> {
        match self.peek() {
            Some('{') => {
                self.eat('{');
                let fields = self.params(Some('}'))?;
                self.expect('}')?;
                Ok(Primary::Type(Type::Record(fields)))
            }
            Some('(') => {
                self.eat('(');
                let t = self.ty()?;
                self.expect(')')?;
                Ok(Primary::Type(t))
            }
            _ => {
                let w = self.name()?;
                // `list|compact|grid` is three words, not a list.
                if w == "list" && self.peek() != Some('|') {
                    return Ok(Primary::Type(Type::List(Box::new(match self.primary()? {
                        Primary::Type(t) => t,
                        Primary::Word(w) => return self.fail(&format!("“{w}” is not a type")),
                    }))));
                }
                Ok(match WORDS.iter().find(|(name, _)| *name == w) {
                    Some((_, t)) => Primary::Type(t.clone()),
                    None => Primary::Word(w),
                })
            }
        }
    }
}

enum Primary {
    Type(Type),
    Word(String),
}

impl Primary {
    /// In a one-of, even a type's name is only a word: `text|path` means
    /// the words.
    fn as_word(&self) -> String {
        match self {
            Self::Type(t) => t.to_string(),
            Self::Word(w) => w.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, ty: Type, optional: bool) -> Param {
        Param::new(name, ty, optional)
    }

    #[test]
    fn signatures_are_read() {
        assert_eq!(parse_params(""), Ok(vec![]));
        assert_eq!(parse_params("path: path, line?: integer"), Ok(vec![p("path", Type::Path, false), p("line", Type::Integer, true)]));
        // A message's text says nothing of where it goes.
        let body = Param { target: false, ..p("body", Type::Text, true) };
        assert_eq!(parse_params("to: text, ~body?: text"), Ok(vec![p("to", Type::Text, false), body.clone()]));
        assert_eq!(write_params(&[body]), "~body?: text");
        assert_eq!(parse_params("scheme: auto|light|dark"), Ok(vec![p("scheme", Type::OneOf(vec!["auto".into(), "light".into(), "dark".into()]), false)]));
        assert_eq!(parse_params("paths: list path"), Ok(vec![p("paths", Type::List(Box::new(Type::Path)), false)]));
        assert_eq!(parse_params("area: {x: number, y?: number}"), Ok(vec![p("area", Type::Record(vec![p("x", Type::Number, false), p("y", Type::Number, true)]), false)]));
        assert_eq!(parse_type("list (a|b)"), Ok(Type::List(Box::new(Type::OneOf(vec!["a".into(), "b".into()])))));
        assert_eq!(parse_type("list {name: text}").unwrap().to_string(), "list {name: text}");
        assert_eq!(parse_params("a: text, b?: list (x|y), c: {d: integer}").map(|ps| write_params(&ps)), Ok("a: text, b?: list (x|y), c: {d: integer}".into()));
    }

    #[test]
    fn mistakes_in_a_signature_say_where() {
        assert!(parse_params("path: paht").unwrap_err().contains("“paht” is not a type"));
        assert!(parse_params("path path").unwrap_err().contains("expected “:”"));
        assert!(parse_params("a: text, a: text").unwrap_err().contains("named twice"));
        assert!(parse_params("mode: a|b|a").unwrap_err().contains("there twice"));
        assert!(parse_params("r: {x: number").unwrap_err().contains("expected “}”"));
        assert!(parse_params("a: text b: text").unwrap_err().contains("expected “,”"));
    }

    #[test]
    fn event_fields_may_go_without_types() {
        assert_eq!(parse_fields("path, language"), Ok(vec![p("path", Type::Any, false), p("language", Type::Any, false)]));
        assert_eq!(parse_fields("path: path, size: integer, how"), Ok(vec![p("path", Type::Path, false), p("size", Type::Integer, false), p("how", Type::Any, false)]));
        assert_eq!(parse_fields(""), Ok(vec![]));
        assert_eq!(parse_fields("area: {x: number, y: number}, ok: bool").unwrap().len(), 2);
    }

    #[test]
    fn usage_reads_as_neo_always_showed_it() {
        assert_eq!(usage(&parse_params("path: path, line?: integer").unwrap()), "PATH [LINE]");
        assert_eq!(usage(&parse_params("on: bool").unwrap()), "true|false");
        assert_eq!(usage(&parse_params("app: text, channel: stable|nightly").unwrap()), "APP stable|nightly");
        assert_eq!(usage(&[]), "");
    }

    #[test]
    fn values_are_taken_as_their_type_or_refused() {
        let ok = |t: &str, v: Value| parse_type(t).unwrap().coerce(&v);
        assert_eq!(ok("number", json!("7")), Ok(json!(7.0)));
        assert_eq!(ok("number", json!(2.5)), Ok(json!(2.5)));
        assert_eq!(ok("number", json!("seven")), Err("a number, not “seven”".into()));
        assert_eq!(ok("integer", json!("12")), Ok(json!(12)));
        assert_eq!(ok("integer", json!(3.0)), Ok(json!(3)));
        assert!(ok("integer", json!(2.5)).is_err());
        assert_eq!(ok("bool", json!("on")), Ok(json!(true)));
        assert_eq!(ok("bool", json!("no")), Ok(json!(false)));
        assert!(ok("bool", json!("maybe")).is_err());
        assert_eq!(ok("text", json!(12)), Ok(json!("12")));
        assert!(ok("path", json!("")).is_err());
        assert!(ok("path", json!(3)).is_err());
        assert_eq!(ok("url", json!("https://neo.example")), Ok(json!("https://neo.example")));
        assert!(ok("url", json!("neo.example")).is_err());
        assert!(ok("time", json!("2026-12-29T17:05:00Z")).is_ok());
        assert!(ok("time", json!("tomorrow")).is_err());
        assert_eq!(ok("auto|light|dark", json!("dark")), Ok(json!("dark")));
        assert_eq!(ok("auto|light|dark", json!("Dark")), Ok(json!("dark")), "any case, given back as the command's word");
        assert_eq!(ok("auto|light|dark", json!("dim")), Err("one of auto, light or dark, not “dim”".into()));
        assert_eq!(parse_type("list|compact|grid"), Ok(Type::OneOf(vec!["list".into(), "compact".into(), "grid".into()])));
        assert_eq!(parse_type("list (list|grid)").unwrap().to_string(), "list (list|grid)");
        assert_eq!(ok("list path", json!("a.txt")), Ok(json!(["a.txt"])));
        assert_eq!(ok("list integer", json!(["1", 2])), Ok(json!([1, 2])));
        assert!(ok("list integer", json!([1, "x"])).unwrap_err().contains("item 2"));
        assert_eq!(ok("{x: number, y?: number}", json!({"x": "1"})), Ok(json!({"x": 1.0})));
        assert!(ok("{x: number}", json!({"x": 1, "z": 2})).unwrap_err().contains("no field “z”"));
        assert!(ok("{x: number}", json!({})).unwrap_err().contains("x is missing"));
        assert_eq!(ok("any", json!({"a": [1]})), Ok(json!({"a": [1]})));
        assert_eq!(ok("unit", json!(5)), Ok(Value::Null));
    }

    #[test]
    fn json_schema_describes_each_type() {
        let s = object_schema(&parse_params("path: path, line?: integer, mode: a|b, tags: list text").unwrap());
        assert_eq!(s["type"], "object");
        assert_eq!(s["required"], json!(["path", "mode", "tags"]));
        assert_eq!(s["properties"]["path"], json!({"type": "string", "x-neo-type": "path"}));
        assert_eq!(s["properties"]["line"], json!({"type": "integer"}));
        assert_eq!(s["properties"]["mode"], json!({"type": "string", "enum": ["a", "b"]}));
        assert_eq!(s["properties"]["tags"], json!({"type": "array", "items": {"type": "string"}}));
        assert_eq!(s["additionalProperties"], json!(false));
        assert_eq!(Type::Url.json_schema(), json!({"type": "string", "format": "uri"}));
    }
}
