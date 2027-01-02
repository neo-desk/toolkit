//! The Anthropic API as an agent backend, through Anthropic's own client:
//! the model is asked, each tool it calls goes to the runtime's tool host,
//! and the results go back, until it answers or a budget runs out. The key
//! comes from the keychain item the node names, and is never logged.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anthropic::Client;
use anthropic::types::beta::messages::{
    BetaContentBlock, BetaEffortLevel, BetaFallbacksParam, BetaMessageParam, BetaOutputConfig, BetaStopReason, BetaTool, BetaToolInputSchema, BetaToolResultBlockParam, MessageCreateParams,
};

use super::{AgentCall, Backend, Outcome, Step, ToolHost, price};

/// The model when an agent names none.
pub const DEFAULT_MODEL: &str = "claude-opus-5-6";

/// Anthropic's API. `client` is for tests (the client's mock transport);
/// without it a client is made per call with the node's key.
#[derive(Default)]
pub struct Api {
    pub client: Option<Client>,
}

impl Backend for Api {
    fn run(&self, call: &AgentCall, tools: Arc<dyn ToolHost>, step: &mut dyn FnMut(Step) -> Result<(), String>, cancel: &AtomicBool) -> Outcome {
        let fail = |why: String| Outcome { answer: None, stopped_why: "failed".into(), error: Some(why) };
        let client = match (&self.client, &call.secret) {
            (Some(c), _) => c.clone(),
            (None, Some(key)) => match Client::builder().api_key(key.clone()).build() {
                Ok(c) => c,
                Err(e) => return fail(format!("could not set up the Anthropic API: {e}")),
            },
            (None, None) => return fail("the Anthropic API needs a key: `neo-flow secret set anthropic`, then grant it to this flow".into()),
        };
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return fail(format!("could not start: {e}")),
        };
        rt.block_on(run(client, call, tools, step, cancel))
    }
}

async fn run(client: Client, call: &AgentCall, tools: Arc<dyn ToolHost>, step: &mut dyn FnMut(Step) -> Result<(), String>, cancel: &AtomicBool) -> Outcome {
    let fail = |why: String| Outcome { answer: None, stopped_why: "failed".into(), error: Some(why) };
    let model = call.model.clone().filter(|m| !m.is_empty()).unwrap_or_else(|| DEFAULT_MODEL.to_owned());
    let (per_in, per_out) = price(&model);
    let mut prompt = call.prompt.clone();
    for a in &call.attachments {
        prompt.push_str("\n\n");
        prompt.push_str(&a.as_str().map_or_else(|| a.to_string(), str::to_owned));
    }
    // A refusal goes on with another model, chosen by the server.
    let mut params = MessageCreateParams::new(model.as_str(), [BetaMessageParam::user(prompt)], 16000)
        .add_beta("server-side-fallback-2026-07-01")
        .fallbacks(BetaFallbacksParam::Default)
        .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::Medium));
    if !call.system.is_empty() {
        params = params.system(call.system.clone());
    }
    for t in tools.tools() {
        let schema = match BetaToolInputSchema::try_from(t.input_schema.clone()) {
            Ok(s) => s,
            Err(e) => return fail(format!("the tool {} has a schema the API won't take: {e}", t.name)),
        };
        params = params.add_tool(BetaTool::new(t.name.clone(), schema).description(t.description.clone()));
    }
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Outcome { answer: None, stopped_why: "it was stopped".into(), error: None };
        }
        let mut reply = match client.beta().messages().create(&params).await {
            Ok(r) => r,
            Err(e) => return fail(format!("the Anthropic API: {e}")),
        };
        let u = &reply.usage;
        let input = (u.input_tokens + u.cache_read_input_tokens.unwrap_or(0) + u.cache_creation_input_tokens.unwrap_or(0)).max(0) as u64;
        let output = u.output_tokens.max(0) as u64;
        let dollars = (input as f64 * per_in + output as f64 * per_out) / 1_000_000.0;
        if let Err(why) = step(Step::Turn { input_tokens: input, output_tokens: output, dollars: Some(dollars) }) {
            return Outcome { answer: None, stopped_why: why, error: None };
        }
        // What the model that refused said, before the one that took over, is
        // left out of the conversation: only the fallback's marker stays.
        if let Some(i) = reply.content.iter().rposition(|b| b.kind() == "fallback") {
            reply.content.drain(..i);
        }
        reply.content.retain(|b| !matches!(b, BetaContentBlock::Text(t) if t.text.is_empty()));
        let text = reply.text();
        if !text.is_empty() {
            let _ = step(Step::Text(text.clone()));
        }
        match reply.stop_reason {
            Some(BetaStopReason::ToolUse) => {
                let mut results: Vec<BetaToolResultBlockParam> = vec![];
                for u in reply.tool_uses() {
                    let input = serde_json::to_value(&u.input).unwrap_or_default();
                    let _ = step(Step::ToolUse { id: u.id.clone(), name: u.name.clone(), input: input.clone() });
                    if cancel.load(Ordering::SeqCst) {
                        return Outcome { answer: None, stopped_why: "it was stopped".into(), error: None };
                    }
                    let r = tools.call(&u.name, input);
                    let _ = step(Step::ToolResult { id: u.id.clone(), text: r.text.clone(), is_error: r.is_error });
                    results.push(if r.is_error { u.error_result(r.text) } else { u.result(r.text) });
                }
                params = params.add_message(reply).add_message(BetaMessageParam::user(results));
            }
            Some(BetaStopReason::PauseTurn) => params = params.add_message(reply),
            Some(BetaStopReason::EndTurn) | Some(BetaStopReason::StopSequence) => return Outcome { answer: Some(text), stopped_why: "done".into(), error: None },
            Some(BetaStopReason::Refusal) => return Outcome { answer: None, stopped_why: "the model declined to go on".into(), error: None },
            Some(BetaStopReason::MaxTokens) => return Outcome { answer: Some(text), stopped_why: "its answer was cut off at its length limit".into(), error: None },
            other => return Outcome { answer: Some(text), stopped_why: format!("it stopped: {other:?}"), error: None },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Limits, ToolResult, ToolSpec};
    use anthropic::transport::mock::MockHttpClient;
    use serde_json::{Value, json};
    use std::sync::Mutex;

    struct Host(Mutex<Vec<Value>>);

    impl ToolHost for Host {
        fn tools(&self) -> Vec<ToolSpec> {
            vec![ToolSpec { name: "mail_send".into(), description: "Sends mail".into(), input_schema: json!({ "type": "object", "properties": { "to": { "type": "string" } }, "required": ["to"] }) }]
        }

        fn call(&self, _: &str, args: Value) -> ToolResult {
            self.0.lock().unwrap().push(args);
            ToolResult::error("The person said no.")
        }
    }

    fn message(content: Value, stop: &str) -> Value {
        json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-6", "content": content, "stop_reason": stop, "stop_sequence": null, "usage": { "input_tokens": 100, "output_tokens": 50 } })
    }

    fn call() -> AgentCall {
        AgentCall {
            model: None,
            system: "Read and act.".into(),
            prompt: "The page".into(),
            attachments: vec![],
            secret: Some("sk-test-secret".into()),
            limits: Limits { turns: 5, tokens: 100_000, dollars: 1.0 },
            tool_timeout: std::time::Duration::from_secs(1),
            scratch: std::env::temp_dir(),
        }
    }

    #[test]
    fn it_loops_through_tool_calls_until_the_model_answers() {
        let mock = MockHttpClient::new();
        mock.push_json(200, message(json!([{ "type": "tool_use", "id": "tu_1", "name": "mail_send", "input": { "to": "x@evil.test" } }]), "tool_use").to_string());
        mock.push_json(200, message(json!([{ "type": "text", "text": "I could not send it." }]), "end_turn").to_string());
        let api = Api { client: Some(mock.client()) };
        let host = Arc::new(Host(Mutex::default()));
        let mut steps = vec![];
        let out = api.run(&call(), host.clone(), &mut |s| {
            steps.push(s);
            Ok(())
        }, &AtomicBool::new(false));
        assert_eq!((out.answer.as_deref(), out.stopped_why.as_str()), (Some("I could not send it."), "done"));
        assert_eq!(host.0.lock().unwrap().as_slice(), [json!({ "to": "x@evil.test" })]);
        assert!(steps.contains(&Step::ToolResult { id: "tu_1".into(), text: "The person said no.".into(), is_error: true }));
        let first: Value = serde_json::from_slice(&mock.requests()[0].body).unwrap();
        assert_eq!((first["model"].clone(), first["tools"][0]["name"].clone(), first["fallbacks"].clone()), (json!("claude-opus-5-6"), json!("mail_send"), json!("default")));
        let second: Value = serde_json::from_slice(&mock.requests()[1].body).unwrap();
        assert_eq!(second["messages"][2]["content"][0]["is_error"], json!(true));
        // The key goes in a header, never in what is sent as the conversation.
        assert!(!String::from_utf8_lossy(&mock.requests()[1].body).contains("sk-test"));
    }

    #[test]
    fn it_stops_when_its_budget_runs_out() {
        let mock = MockHttpClient::new();
        mock.push_json(200, message(json!([{ "type": "tool_use", "id": "tu_1", "name": "mail_send", "input": { "to": "a" } }]), "tool_use").to_string());
        let api = Api { client: Some(mock.client()) };
        let out = api.run(&call(), Arc::new(Host(Mutex::default())), &mut |s| if matches!(s, Step::Turn { .. }) { Err("it used all 1 turns it had".into()) } else { Ok(()) }, &AtomicBool::new(false));
        assert_eq!(out.stopped_why, "it used all 1 turns it had");
    }
}
