//! The MCP server an agent run gets: on 127.0.0.1, behind a token made for
//! that run, serving exactly the tools wired into the agent's Tools slot.
//! It speaks MCP's Streamable HTTP transport with plain JSON answers and
//! keeps no state between requests, as the 2026-07-28 revision has it
//! (`server/discover`, the protocol version in each request's `_meta`,
//! `resultType` on results, `ttlMs` and `cacheScope` on lists); it also
//! answers the older `initialize` handshake, for clients that still send
//! it. Nothing here relies on roots, sampling or elicitation. A tool call
//! is held open until the runtime answers, which may be after a person
//! has said yes or no.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::ToolHost;

/// The revision served, newest first.
pub const VERSIONS: [&str; 3] = ["2026-07-28", "2025-11-25", "2025-06-18"];

/// A running server, stopped when dropped.
pub struct Server {
    pub url: String,
    pub token: String,
    stop: Arc<AtomicBool>,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the listener so that it sees it is to stop.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

/// A token no one else can guess: from the system's random source, on
/// every system. With none to be had there is no server.
fn token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| format!("could not make the agent's tool server a token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Connections served at once; more wait to be taken.
const MOST_CONNECTIONS: usize = 16;

/// Starts a server for `host`'s tools.
pub fn serve(host: Arc<dyn ToolHost>) -> Result<Server, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("could not start the agent's tool server: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = token()?;
    let stop = Arc::new(AtomicBool::new(false));
    let (t, s) = (token.clone(), stop.clone());
    let open = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::Builder::new()
        .name("flow-mcp".into())
        .spawn(move || {
            for conn in listener.incoming() {
                if s.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(conn) = conn else { continue };
                while open.load(Ordering::SeqCst) >= MOST_CONNECTIONS && !s.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                open.fetch_add(1, Ordering::SeqCst);
                let (host, t, s, open) = (host.clone(), t.clone(), s.clone(), open.clone());
                let _ = std::thread::Builder::new().name("flow-mcp-conn".into()).spawn(move || {
                    connection(conn, host.as_ref(), &t, &s);
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Server { url: format!("http://127.0.0.1:{port}/mcp"), token, stop, port })
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

fn read_request(r: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    let mut headers = vec![];
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).ok()? == 0 {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    let len: usize = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    if len > 16 << 20 {
        return None;
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    Some(Request { method, path, headers, body })
}

fn respond(w: &mut TcpStream, status: &str, body: Option<&Value>) -> std::io::Result<()> {
    let text = body.map(Value::to_string).unwrap_or_default();
    let kind = if body.is_some() { "Content-Type: application/json\r\n" } else { "" };
    write!(w, "HTTP/1.1 {status}\r\n{kind}Content-Length: {}\r\nConnection: keep-alive\r\n\r\n{text}", text.len())?;
    w.flush()
}

/// Whether two tokens are the same, taking as long whatever differs.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn connection(conn: TcpStream, host: &dyn ToolHost, token: &str, stop: &AtomicBool) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(600)));
    let Ok(mut w) = conn.try_clone() else { return };
    let mut r = BufReader::new(conn);
    while let Some(req) = read_request(&mut r) {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let authorised = req.header("authorization").and_then(|a| a.strip_prefix("Bearer ")).is_some_and(|t| same(t.trim(), token));
        let sent = if !authorised {
            respond(&mut w, "401 Unauthorized", Some(&json!({ "error": "this server is for one agent run, and wants its token" })))
        } else if req.path.split('?').next() != Some("/mcp") {
            respond(&mut w, "404 Not Found", None)
        } else if req.method != "POST" {
            // No server-to-client stream: nothing changes during a run.
            respond(&mut w, "405 Method Not Allowed", None)
        } else {
            match serde_json::from_slice::<Value>(&req.body) {
                Err(e) => respond(&mut w, "400 Bad Request", Some(&error(Value::Null, -32700, &format!("not JSON: {e}")))),
                Ok(Value::Array(batch)) => {
                    let answers: Vec<Value> = batch.iter().filter_map(|m| answer(m, host)).collect();
                    if answers.is_empty() { respond(&mut w, "202 Accepted", None) } else { respond(&mut w, "200 OK", Some(&Value::Array(answers))) }
                }
                Ok(m) => match answer(&m, host) {
                    Some(a) => respond(&mut w, "200 OK", Some(&a)),
                    None => respond(&mut w, "202 Accepted", None),
                },
            }
        };
        if sent.is_err() {
            return;
        }
    }
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn server_info() -> Value {
    json!({ "name": "neo-flow", "title": "Neo Flow's tools for this agent", "version": env!("CARGO_PKG_VERSION") })
}

/// What a client asked for, or none for a notification.
pub fn answer(m: &Value, host: &dyn ToolHost) -> Option<Value> {
    let id = m.get("id").cloned()?;
    let method = m["method"].as_str().unwrap_or("");
    let params = &m["params"];
    let asked_version = params["_meta"]["io.modelcontextprotocol/protocolVersion"].as_str().or(params["protocolVersion"].as_str());
    if let Some(v) = asked_version
        && !VERSIONS.contains(&v)
        && method != "initialize"
    {
        return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32022, "message": format!("protocol version {v} is not served"), "data": { "supported": VERSIONS } } }));
    }
    let meta = json!({ "io.modelcontextprotocol/serverInfo": server_info() });
    let capabilities = json!({ "tools": { "listChanged": false } });
    let result = match method {
        "server/discover" => json!({ "resultType": "complete", "supportedVersions": VERSIONS, "capabilities": capabilities, "serverInfo": server_info(), "_meta": meta }),
        "initialize" => {
            let v = asked_version.filter(|v| VERSIONS.contains(v)).unwrap_or(VERSIONS[1]);
            json!({ "protocolVersion": v, "capabilities": capabilities, "serverInfo": server_info() })
        }
        "ping" => json!({}),
        "tools/list" => {
            let tools: Vec<Value> = host.tools().iter().map(|t| json!({ "name": t.name, "description": t.description, "inputSchema": t.input_schema })).collect();
            json!({ "resultType": "complete", "tools": tools, "ttlMs": 0, "cacheScope": "private", "_meta": meta })
        }
        "tools/call" => {
            let Some(name) = params["name"].as_str() else { return Some(error(id, -32602, "tools/call needs a name")) };
            if !host.tools().iter().any(|t| t.name == name) {
                return Some(error(id, -32602, &format!("there is no tool {name}")));
            }
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let r = host.call(name, args);
            json!({ "resultType": "complete", "content": [{ "type": "text", "text": r.text }], "isError": r.is_error, "_meta": meta })
        }
        "resources/list" => json!({ "resultType": "complete", "resources": [], "ttlMs": 0, "cacheScope": "private" }),
        "prompts/list" => json!({ "resultType": "complete", "prompts": [], "ttlMs": 0, "cacheScope": "private" }),
        other => return Some(error(id, -32601, &format!("{other} is not served here"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// What Claude Code is given with `--mcp-config`: this server, by its URL
/// and token.
pub fn config(s: &Server) -> Value {
    json!({ "mcpServers": { "flow": { "type": "http", "url": s.url, "headers": { "Authorization": format!("Bearer {}", s.token) } } } })
}

/// A minimal client, for tests and fake agents: posts one request and
/// gives the JSON answer.
pub fn post(url: &str, token: &str, body: &Value) -> Result<Value, String> {
    let rest = url.strip_prefix("http://").ok_or("not an http URL")?;
    let (addr, path) = rest.split_once('/').map_or((rest, "/".to_owned()), |(a, p)| (a, format!("/{p}")));
    let mut s = TcpStream::connect(addr).map_err(|e| e.to_string())?;
    let text = body.to_string();
    write!(s, "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{text}", text.len()).map_err(|e| e.to_string())?;
    let mut r = BufReader::new(s);
    let mut status = String::new();
    r.read_line(&mut status).map_err(|e| e.to_string())?;
    let mut len = 0;
    loop {
        let mut h = String::new();
        r.read_line(&mut h).map_err(|e| e.to_string())?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).map_err(|e| e.to_string())?;
    if !status.contains(" 200 ") {
        return Err(format!("{}: {}", status.trim(), String::from_utf8_lossy(&body)));
    }
    serde_json::from_slice(&body).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ToolResult, ToolSpec};

    struct Echo;

    impl ToolHost for Echo {
        fn tools(&self) -> Vec<ToolSpec> {
            vec![ToolSpec { name: "echo".into(), description: "Says it back".into(), input_schema: json!({ "type": "object", "properties": { "x": { "type": "string" } } }) }]
        }

        fn call(&self, _: &str, args: Value) -> ToolResult {
            ToolResult::ok(args["x"].as_str().unwrap_or("").to_owned())
        }
    }

    #[test]
    fn it_serves_only_its_tools_to_whoever_has_its_token() {
        let s = serve(Arc::new(Echo)).unwrap();
        let meta = json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28" });
        let d = post(&s.url, &s.token, &json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": { "_meta": meta } })).unwrap();
        assert_eq!(d["result"]["supportedVersions"][0], "2026-07-28");
        let l = post(&s.url, &s.token, &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": { "_meta": meta } })).unwrap();
        assert_eq!(l["result"]["tools"][0]["name"], "echo");
        assert_eq!(l["result"]["cacheScope"], "private");
        let c = post(&s.url, &s.token, &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "echo", "arguments": { "x": "hi" }, "_meta": meta } })).unwrap();
        assert_eq!((c["result"]["content"][0]["text"].clone(), c["result"]["isError"].clone()), (json!("hi"), json!(false)));
        let none = post(&s.url, &s.token, &json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "rm", "arguments": {} } })).unwrap();
        assert!(none["error"]["message"].as_str().unwrap().contains("no tool rm"));
        // The old handshake still works.
        let i = post(&s.url, &s.token, &json!({ "jsonrpc": "2.0", "id": 5, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } })).unwrap();
        assert_eq!(i["result"]["protocolVersion"], "2025-06-18");
        let old = post(&s.url, &s.token, &json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/list", "params": { "_meta": { "io.modelcontextprotocol/protocolVersion": "1999-01-01" } } })).unwrap();
        assert_eq!(old["error"]["code"], -32022);
        assert!(post(&s.url, "wrong", &json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/list" })).unwrap_err().contains("401"));
        assert_eq!(config(&s)["mcpServers"]["flow"]["headers"]["Authorization"], format!("Bearer {}", s.token));
        // Random on every system.
        let (a, b) = (token().unwrap(), token().unwrap());
        assert!(a != b && a.len() == 48 && a.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
