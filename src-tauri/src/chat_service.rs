//! The in-app chat flow shared by the desktop app (Tauri command) and the web UI
//! (`/web/chat`): build the request, stream it, support stopping, and write the request log.
//!
//! When the user turns on MCP tools, the tools of every enabled MCP server are offered to
//! the model. Each time the model answers with tool calls, the calls are run through
//! `McpManager` and their results are sent back, until the model gives a plain answer or
//! `MAX_TOOL_ROUNDS` is reached.

use crate::auth::{now_ts, token_estimate};
use crate::db::Db;
use crate::inference::{ChatCompletionRequest, ChatMessage, ChatMessageContent};
use crate::model_runtime::ModelRuntime;
use crate::types::{InferenceParams, RequestLogRecord};
use serde_json::{json, Value};

/// After this many rounds of tool calls the model is asked to answer without tools.
const MAX_TOOL_ROUNDS: usize = 8;

pub struct AppChatRequest {
    pub user_id: i64,
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub params: Option<InferenceParams>,
    /// Lets the caller stop this request with `ModelRuntime::cancel_chat`.
    pub request_id: Option<String>,
    /// Recorded as the log's API key prefix: "desktop" or "web".
    pub source: &'static str,
    /// Offer the configured MCP tools to the model. Only admins may run tools.
    pub use_tools: bool,
}

/// Receives chat progress: text fragments and tool-call updates.
pub struct ChatCallbacks<'a> {
    pub on_delta: &'a (dyn Fn(&str) + Send + Sync),
    /// Called with `{id, name, server, tool, arguments, status, result}` when a tool call
    /// starts (`status: "running"`) and when it ends (`"done"` or `"error"`).
    pub on_tool: &'a (dyn Fn(&Value) + Send + Sync),
}

struct LoopOutcome {
    finish_reason: Option<String>,
    input_tokens: i64,
    output_tokens: i64,
    time_ms: i64,
}

#[tracing::instrument(skip_all, fields(model = %req.model, num_messages = req.messages.len()), err)]
pub async fn run_app_chat(
    db: &Db,
    runtime: &ModelRuntime,
    req: AppChatRequest,
    callbacks: ChatCallbacks<'_>,
) -> Result<Value, String> {
    tracing::info!("chat request started");
    let AppChatRequest { user_id, model, messages, params, request_id, source, use_tools } = req;
    let num_messages = messages.len();
    let input_text = messages
        .iter()
        .map(|message| format!("{}: {}", message.role, message.content.to_log_text()))
        .collect::<Vec<_>>()
        .join("\n");

    let toolset = if use_tools {
        let user = db.get_user(user_id)?;
        if user.role != "admin" {
            return Err("MCP tools are only available to admins.".into());
        }
        if model.starts_with("claude-") {
            return Err("MCP tools work with local models only.".into());
        }
        let log_runtime = runtime.clone();
        let log = move |line: String| {
            let runtime = log_runtime.clone();
            tokio::spawn(async move { runtime.push_log(line).await });
        };
        let toolset = runtime.mcp.toolset(db, &log).await?;
        (!toolset.is_empty()).then_some(toolset)
    } else {
        None
    };

    let base_request = ChatCompletionRequest {
        model: model.clone(),
        messages: Vec::new(),
        temperature: params.as_ref().and_then(|p| p.temperature),
        max_tokens: params.as_ref().and_then(|p| p.max_tokens).or(Some(2048)),
        top_p: params.as_ref().and_then(|p| p.top_p),
        top_k: params.as_ref().and_then(|p| p.top_k),
        min_p: params.as_ref().and_then(|p| p.min_p),
        repeat_penalty: params.as_ref().and_then(|p| p.repeat_penalty),
        presence_penalty: params.as_ref().and_then(|p| p.presence_penalty),
        stop: params.as_ref().and_then(|p| p.stop.clone()),
        tools: None,
        tool_choice: None,
    };
    runtime
        .push_log(format!(
            "> chat  model=\"{}\"  messages={}  tools={}  input=\"{}\"",
            model,
            num_messages,
            toolset.as_ref().map(|t| t.tools.len()).unwrap_or(0),
            crate::truncate_log(&input_text, 120)
        ))
        .await;

    let log = |output_text: String, input_tokens: i64, output_tokens: i64, status_code: i64, error: Option<String>| {
        let _ = db.add_log(&RequestLogRecord {
            id: 0,
            user_id,
            username: None,
            display_name: None,
            api_key_prefix: source.into(),
            endpoint: "/app/chat".into(),
            model: Some(model.clone()),
            input_text: input_text.clone(),
            output_text,
            input_tokens,
            output_tokens,
            status_code,
            error_message: error,
            created_at: now_ts(),
        });
    };

    let cancel = request_id.as_ref().map(|id| runtime.register_chat(id));
    // Text streamed so far, kept outside the request future so a stop can still return it.
    let partial = std::sync::Mutex::new(String::new());
    // Tool calls made so far, returned with the answer so the UI can show them.
    let steps = std::sync::Mutex::new(Vec::<Value>::new());
    let forward = |delta: &str| {
        partial.lock().unwrap().push_str(delta);
        (callbacks.on_delta)(delta);
    };

    let chat_loop = async {
        let mut messages = messages;
        let mut outcome = LoopOutcome { finish_reason: None, input_tokens: 0, output_tokens: 0, time_ms: 0 };
        for round in 0..=MAX_TOOL_ROUNDS {
            let offer_tools = toolset.is_some() && round < MAX_TOOL_ROUNDS;
            let mut request = base_request.clone();
            request.messages = messages.clone();
            if offer_tools {
                request.tools = toolset.as_ref().map(|t| t.tools.clone());
            }
            let streamed_before = partial.lock().unwrap().len();
            let result = crate::inference::run_chat_streaming(db, runtime, request, Some(&forward)).await?;
            // Remote (Claude) models are not streamed; their text only arrives in the result.
            if partial.lock().unwrap().len() == streamed_before && !result.output_text.is_empty() {
                partial.lock().unwrap().push_str(&result.output_text);
            }
            outcome.input_tokens += result.input_tokens;
            outcome.output_tokens += result.output_tokens;
            outcome.time_ms += result.time_ms;
            let Some(choice) = result.response.choices.into_iter().next() else { break };
            outcome.finish_reason = choice.finish_reason.clone();
            let calls = choice.message.tool_calls.clone().unwrap_or_default();
            let (Some(toolset), true, false) = (toolset.as_ref(), offer_tools, calls.is_empty()) else { break };

            messages.push(ChatMessage {
                role: "assistant".into(),
                content: choice.message.content.clone(),
                tool_calls: Some(calls.clone()),
                tool_call_id: None,
            });
            for call in calls {
                let call_id = call["id"].as_str().unwrap_or_default().to_string();
                let name = call["function"]["name"].as_str().unwrap_or_default().to_string();
                let raw_arguments = call["function"]["arguments"].as_str().unwrap_or("{}");
                let arguments: Value = if raw_arguments.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(raw_arguments).unwrap_or(Value::Null)
                };
                let route = toolset.route(&name).map(|(s, t)| (s.to_string(), t.to_string()));
                let mut event = json!({
                    "id": call_id,
                    "name": name,
                    "server": route.as_ref().map(|r| r.0.clone()),
                    "tool": route.as_ref().map(|r| r.1.clone()),
                    "arguments": if arguments.is_null() { Value::String(raw_arguments.to_string()) } else { arguments.clone() },
                    "status": "running",
                    "result": Value::Null,
                });
                (callbacks.on_tool)(&event);
                runtime
                    .push_log(format!("[mcp] call {name}  args={}", crate::truncate_log(raw_arguments, 160)))
                    .await;
                let (text, failed) = match (&route, arguments.is_null()) {
                    (None, _) => (format!("Error: there is no tool named \"{name}\"."), true),
                    (Some(_), true) => (format!("Error: the arguments are not valid JSON: {raw_arguments}"), true),
                    (Some((server, tool)), false) => match runtime.mcp.call_tool(server, tool, arguments.clone()).await {
                        Ok(out) => (out.text, out.is_error),
                        Err(err) => (format!("Error: {err}"), true),
                    },
                };
                runtime
                    .push_log(format!(
                        "[mcp] {} {name}  {}",
                        if failed { "error" } else { "done" },
                        crate::truncate_log(&text, 160)
                    ))
                    .await;
                event["status"] = json!(if failed { "error" } else { "done" });
                event["result"] = json!(text);
                (callbacks.on_tool)(&event);
                steps.lock().unwrap().push(event);
                let mut tool_message = ChatMessage::new("tool", ChatMessageContent::text(text));
                tool_message.tool_call_id = Some(call_id);
                messages.push(tool_message);
            }
            // Keep the text of successive rounds apart in the visible answer.
            if !partial.lock().unwrap().trim().is_empty() {
                forward("\n\n");
            }
        }
        Ok::<_, String>(outcome)
    };

    // Dropping the in-flight future closes the connection, which stops generation.
    let outcome = match &cancel {
        Some(notify) => tokio::select! {
            res = chat_loop => Some(res),
            _ = notify.notified() => None,
        },
        None => Some(chat_loop.await),
    };
    if let Some(id) = &request_id {
        runtime.finish_chat(id);
    }
    let tool_calls = steps.lock().unwrap().clone();
    let Some(outcome) = outcome else {
        let text = partial.lock().unwrap().trim_end().to_string();
        runtime
            .push_log(format!("< stopped by user  model=\"{}\"  partial_chars={}", model, text.chars().count()))
            .await;
        if text.is_empty() && tool_calls.is_empty() {
            return Err("Generation stopped.".into());
        }
        let output_tokens = token_estimate(&text);
        let input_tokens = token_estimate(&input_text);
        log(text.clone(), input_tokens, output_tokens, 200, None);
        return Ok(json!({
            "text": text,
            "output_tokens": output_tokens,
            "input_tokens": input_tokens,
            "time_ms": 0,
            "finish_reason": "stopped",
            "tool_calls": tool_calls,
        }));
    };
    let result = match outcome {
        Ok(result) => result,
        Err(err) => {
            runtime.push_log(format!("< 400 ERROR  {}", crate::truncate_log(&err, 160))).await;
            log(String::new(), token_estimate(&input_text), 0, 400, Some(err.clone()));
            return Err(err);
        }
    };
    let output_text = partial.lock().unwrap().trim_end().to_string();
    runtime
        .push_log(format!(
            "< 200 OK  in={} out={} total={}  {}ms  {:.1} tok/s{}",
            result.input_tokens,
            result.output_tokens,
            result.input_tokens + result.output_tokens,
            result.time_ms,
            if result.time_ms > 0 { result.output_tokens as f64 * 1000.0 / result.time_ms as f64 } else { 0.0 },
            if tool_calls.is_empty() { String::new() } else { format!("  tool_calls={}", tool_calls.len()) }
        ))
        .await;
    log(output_text.clone(), result.input_tokens, result.output_tokens, 200, None);
    tracing::info!(output_tokens = result.output_tokens, time_ms = result.time_ms, "chat completed");
    Ok(json!({
        "text": output_text,
        "output_tokens": result.output_tokens,
        "input_tokens": result.input_tokens,
        "time_ms": result.time_ms,
        "finish_reason": result.finish_reason,
        "tool_calls": tool_calls,
    }))
}
