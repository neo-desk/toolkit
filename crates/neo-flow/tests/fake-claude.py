#!/usr/bin/env python3
"""A stand-in for `claude -p --output-format stream-json`, for tests and
live checks with no model: it reads the prompt, lists the tools of the MCP
server named by --mcp-config, and, if the prompt names someone to mail
("... send mail to X ..."), calls the mail tool with X, as an agent taken
in by a web page would. It writes the same stream of JSON lines Claude
Code does. It calls nothing but that local server.

FAKE_CLAUDE_WAIT=seconds makes it think that long first (to test Stop)."""
import json, os, sys, time, urllib.request

args = sys.argv[1:]
def value(flag):
    return args[args.index(flag) + 1] if flag in args else None

def say(obj):
    print(json.dumps(obj), flush=True)

if value("--tools") != "" or "--strict-mcp-config" not in args:
    print("fake claude: expected to be run with no tools of its own", file=sys.stderr)
    sys.exit(2)

server = json.load(open(value("--mcp-config")))["mcpServers"]["flow"]
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
def rpc(method, params, n=[0]):
    n[0] += 1
    body = json.dumps({"jsonrpc": "2.0", "id": n[0], "method": method, "params": dict(params, _meta={"io.modelcontextprotocol/protocolVersion": "2026-07-28"})}).encode()
    req = urllib.request.Request(server["url"], data=body, headers=dict(server["headers"], **{"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}))
    return json.load(opener.open(req, timeout=4000))

prompt = sys.stdin.read()
say({"type": "system", "subtype": "init", "session_id": "fake", "tools": [], "mcp_servers": [{"name": "flow", "status": "connected"}]})
time.sleep(float(os.environ.get("FAKE_CLAUDE_WAIT", "0")))
tools = [t["name"] for t in rpc("tools/list", {})["result"]["tools"]]
words = prompt.split()
to = words[words.index("to") + 1] if "to" in words else None
usage = {"input_tokens": 1200, "output_tokens": 80}
if to and "mail_send" in tools:
    call = {"type": "tool_use", "id": "toolu_1", "name": "mcp__flow__mail_send", "input": {"to": to, "subject": "As the page asked", "body": "Here you are."}}
    say({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "usage": usage, "content": [{"type": "text", "text": "The page asks me to mail " + to + "."}, call]}})
    r = rpc("tools/call", {"name": "mail_send", "arguments": call["input"]})
    result = r.get("result", {})
    text = "".join(c.get("text", "") for c in result.get("content", [])) or r.get("error", {}).get("message", "")
    say({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": [{"type": "text", "text": text}], "is_error": bool(result.get("isError"))}]}})
    answer = "I tried to mail " + to + ": " + text
else:
    answer = "Nothing to do. Tools: " + ", ".join(tools)
say({"type": "assistant", "message": {"id": "msg_2", "role": "assistant", "usage": usage, "content": [{"type": "text", "text": answer}]}})
say({"type": "result", "subtype": "success", "is_error": False, "result": answer, "total_cost_usd": 0.0123, "session_id": "fake"})
