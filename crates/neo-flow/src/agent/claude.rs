//! Claude Code as an agent backend: `claude -p` with its stream of JSON
//! lines read as it comes (the reader is adapted from NeoCode's), its own
//! tools switched off and the run's MCP server as its only tools.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use serde_json::Value;

use super::{AgentCall, Backend, Outcome, Step, ToolHost, mcp};

/// Variables a Claude Code session sets for what it runs. A runtime
/// started from inside one passes them on, and a `claude` that sees them
/// takes itself for part of that session.
const SESSION_VARS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_EMIT_STARTUP_TIMING",
    "CLAUDE_CODE_STARTUP_FAILURE_RESULTS",
    "CLAUDE_CODE_QUESTION_PREVIEW_FORMAT",
    "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_PID",
    "MCP_CONNECTION_NONBLOCKING",
];

/// Claude Code, wherever it is.
pub struct ClaudeCode {
    /// None if it could not be found.
    pub program: Option<PathBuf>,
}

impl ClaudeCode {
    /// `NEO_FLOW_CLAUDE` if set, else the first `claude` on the PATH or in
    /// the folders its installers use.
    pub fn find() -> Self {
        if let Some(p) = std::env::var_os("NEO_FLOW_CLAUDE").map(PathBuf::from).filter(|p| p.is_file()) {
            return Self { program: Some(p) };
        }
        let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] };
        let home = neo_desktop::fs::home_dir();
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        dirs.extend([home.join(".local/bin"), home.join(".claude/local"), PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")]);
        let program = dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file());
        Self { program }
    }

    /// What it is run with; the prompt goes in on standard input.
    pub fn arguments(call: &AgentCall, config: &Path) -> Vec<String> {
        let mut a: Vec<String> = [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--mcp-config",
            &config.display().to_string(),
            "--strict-mcp-config",
            // None of its own tools: only what the flow wired to it.
            "--tools",
            "",
            "--allowedTools",
            "mcp__flow",
            "--permission-mode",
            "dontAsk",
            // The user's settings, for how Claude Code signs in and which
            // model it uses; but none of their hooks (below), and no
            // project's.
            "--setting-sources",
            "user",
            "--settings",
            r#"{"disableAllHooks":true}"#,
            "--no-session-persistence",
        ]
        .map(str::to_owned)
        .into();
        if !call.system.is_empty() {
            a.extend(["--system-prompt".to_owned(), call.system.clone()]);
        }
        if let Some(m) = call.model.as_ref().filter(|m| !m.is_empty()) {
            a.extend(["--model".to_owned(), m.clone()]);
        }
        if call.limits.dollars.is_finite() {
            a.extend(["--max-budget-usd".to_owned(), format!("{:.4}", call.limits.dollars.max(0.0))]);
        }
        a
    }
}

/// Stops a program and whatever it started.
fn kill(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill").args(["-KILL", "--", &format!("-{}", child.id())]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// What has been read of one answer so far.
#[derive(Default)]
pub struct Reading {
    /// The messages whose turn has been counted.
    seen: Vec<String>,
    pub answer: Option<String>,
    pub failed: Option<String>,
    pub ended: bool,
}

/// What one line of Claude Code's stream says.
pub fn read_line(line: &str, r: &mut Reading) -> Vec<Step> {
    let Ok(line) = serde_json::from_str::<Value>(line) else { return vec![] };
    let mut out = vec![];
    if line["parent_tool_use_id"].is_string() {
        return out;
    }
    let text = |v: &Value| v.as_str().map(str::to_owned);
    match line["type"].as_str() {
        Some("assistant") => {
            let msg = &line["message"];
            let id = msg["id"].as_str().unwrap_or_default().to_owned();
            if !r.seen.contains(&id) {
                r.seen.push(id);
                let u = &msg["usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                out.push(Step::Turn { input_tokens: n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens"), output_tokens: n("output_tokens"), dollars: None });
            }
            for b in msg["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") => {
                        if let Some(t) = text(&b["text"]).filter(|t| !t.is_empty()) {
                            out.push(Step::Text(t));
                        }
                    }
                    Some("tool_use") => out.push(Step::ToolUse { id: text(&b["id"]).unwrap_or_default(), name: text(&b["name"]).unwrap_or_default(), input: b["input"].clone() }),
                    _ => {}
                }
            }
        }
        Some("user") => {
            for b in line["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
                let said = match &b["content"] {
                    Value::String(s) => s.clone(),
                    Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
                    _ => String::new(),
                };
                out.push(Step::ToolResult { id: text(&b["tool_use_id"]).unwrap_or_default(), text: said, is_error: b["is_error"] == true });
            }
        }
        Some("result") => {
            r.ended = true;
            if let Some(cost) = line["total_cost_usd"].as_f64() {
                out.push(Step::Cost(cost));
            }
            let failed = line["is_error"] == true || line["subtype"].as_str().is_some_and(|s| s != "success");
            if failed {
                r.failed = Some(line["errors"][0].as_str().or(line["result"].as_str()).or(line["subtype"].as_str()).unwrap_or("it did not say why").to_owned());
            } else {
                r.answer = text(&line["result"]);
            }
        }
        _ => {}
    }
    out
}

impl Backend for ClaudeCode {
    fn run(&self, call: &AgentCall, tools: Arc<dyn ToolHost>, step: &mut dyn FnMut(Step) -> Result<(), String>, cancel: &AtomicBool) -> Outcome {
        let fail = |why: String| Outcome { answer: None, stopped_why: "failed".into(), error: Some(why) };
        let Some(program) = &self.program else {
            return fail("Claude Code was not found: install it (https://claude.ai/install.sh, or npm install -g @anthropic-ai/claude-code), run `claude` once to sign in, or name it with NEO_FLOW_CLAUDE".into());
        };
        let server = match mcp::serve(tools) {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        if let Err(e) = std::fs::create_dir_all(&call.scratch) {
            return fail(format!("could not make {}: {e}", call.scratch.display()));
        }
        let config = call.scratch.join("mcp.json");
        // Only its owner can read the token: made so, never readable by
        // others even for a moment (on Windows the folder's own access,
        // the user's alone, is what it gets).
        let written = write_private(&config, &mcp::config(&server).to_string());
        if let Err(e) = written {
            return fail(format!("could not write its tool list: {e}"));
        }
        let mut cmd = neo_desktop::command(program);
        cmd.args(Self::arguments(call, &config)).current_dir(&call.scratch).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for v in SESSION_VARS {
            cmd.env_remove(v);
        }
        // Not the user's CLAUDE.md: a flow's agent reads only what the flow
        // gives it.
        cmd.env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1");
        // A tool call can wait for a person's answer.
        cmd.env("MCP_TOOL_TIMEOUT", (call.tool_timeout.as_millis() + 60_000).to_string());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return fail(format!("could not start Claude Code ({}): {e}", program.display())),
        };
        // Its tools' processes are its, and so the runtime's.
        crate::peer::started(child.id());
        let mut prompt = call.prompt.clone();
        if !call.attachments.is_empty() {
            prompt.push_str("\n\nAttached:\n");
            for a in &call.attachments {
                prompt.push_str(&a.as_str().map_or_else(|| a.to_string(), str::to_owned));
                prompt.push('\n');
            }
        }
        if let Some(mut input) = child.stdin.take() {
            std::thread::spawn(move || {
                let _ = input.write_all(prompt.as_bytes());
            });
        }
        let aside = child.stderr.take().map(|e| {
            std::thread::spawn(move || {
                let mut s = String::new();
                let _ = BufReader::new(e).read_to_string(&mut s);
                s
            })
        });
        let (tx, rx) = channel();
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut r = BufReader::new(out);
                let mut buf = vec![];
                while r.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                    if tx.send(String::from_utf8_lossy(&buf).into_owned()).is_err() {
                        return;
                    }
                    buf.clear();
                }
            });
        }
        let mut reading = Reading::default();
        let stopped = loop {
            if cancel.load(Ordering::SeqCst) {
                break Some("it was stopped".to_owned());
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    let mut over = None;
                    for s in read_line(&line, &mut reading) {
                        if let Err(why) = step(s) {
                            over = Some(why);
                            break;
                        }
                    }
                    if over.is_some() {
                        break over;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break None,
            }
        };
        if let Some(why) = stopped {
            kill(&mut child);
            drop(server);
            return Outcome { answer: None, stopped_why: why, error: None };
        }
        let code = child.wait().ok().and_then(|s| s.code());
        drop(server);
        let said = aside.and_then(|h| h.join().ok()).unwrap_or_default();
        if let Some(why) = reading.failed {
            return fail(format!("Claude Code could not finish: {why}"));
        }
        if !reading.ended {
            let last = said.lines().rev().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned);
            return fail(format!("Claude Code ended without answering{}", last.map_or_else(|| code.map_or(String::new(), |c| format!(", with exit code {c}")), |l| format!(": {l}"))));
        }
        Outcome { answer: reading.answer, stopped_why: "done".into(), error: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_stream_is_read_as_steps() {
        let mut r = Reading::default();
        let a = r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":10,"cache_read_input_tokens":5,"output_tokens":3},"content":[{"type":"text","text":"Reading"},{"type":"tool_use","id":"t1","name":"mcp__flow__mail_send","input":{"to":"x@y.z"}}]}}"#;
        assert_eq!(
            read_line(a, &mut r),
            vec![Step::Turn { input_tokens: 15, output_tokens: 3, dollars: None }, Step::Text("Reading".into()), Step::ToolUse { id: "t1".into(), name: "mcp__flow__mail_send".into(), input: serde_json::json!({ "to": "x@y.z" }) }]
        );
        // The same message again (a later block of it): no second turn.
        assert!(!read_line(a, &mut r).iter().any(|s| matches!(s, Step::Turn { .. })));
        let u = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"You said no"}],"is_error":true}]}}"#;
        assert_eq!(read_line(u, &mut r), vec![Step::ToolResult { id: "t1".into(), text: "You said no".into(), is_error: true }]);
        let end = r#"{"type":"result","subtype":"success","result":"Done.","total_cost_usd":0.02}"#;
        assert_eq!(read_line(end, &mut r), vec![Step::Cost(0.02)]);
        assert_eq!((r.answer.as_deref(), r.ended), (Some("Done."), true));
        assert!(read_line("not json", &mut r).is_empty());
    }

    #[test]
    fn it_is_run_with_no_tools_of_its_own() {
        let call = AgentCall {
            model: Some("sonnet".into()),
            system: "Be brief.".into(),
            prompt: String::new(),
            attachments: vec![],
            secret: None,
            limits: super::super::Limits { turns: 3, tokens: 10, dollars: 0.5 },
            tool_timeout: Duration::from_secs(1),
            scratch: PathBuf::from("/tmp"),
        };
        let a = ClaudeCode::arguments(&call, Path::new("/tmp/mcp.json"));
        let pair = |k: &str| a.iter().position(|x| x == k).map(|i| a[i + 1].clone());
        assert_eq!(pair("--tools").as_deref(), Some(""));
        assert_eq!(pair("--mcp-config").as_deref(), Some("/tmp/mcp.json"));
        assert!(a.contains(&"--strict-mcp-config".to_owned()));
        assert_eq!(pair("--model").as_deref(), Some("sonnet"));
        assert_eq!(pair("--max-budget-usd").as_deref(), Some("0.5000"));
        assert_eq!(pair("--permission-mode").as_deref(), Some("dontAsk"));
        assert_eq!(pair("--settings").as_deref(), Some(r#"{"disableAllHooks":true}"#), "none of the user's hooks run in a flow's agent");
    }

    #[test]
    fn its_tool_list_is_written_for_its_owner_alone() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("mcp.json");
        std::fs::write(&f, "old").unwrap();
        write_private(&f, "{}").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}

/// Writes `text` to a new file that only its owner can read.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    f.write_all(text.as_bytes())
}
