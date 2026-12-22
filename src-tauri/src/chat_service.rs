//! The in-app chat flow shared by the desktop app (Tauri command) and the web UI
//! (`/web/chat`): build the request, stream it, support stopping, and write the request log.

use crate::auth::{now_ts, token_estimate};
use crate::db::Db;
use crate::inference::{partial_output_tokens, run_chat_with, thinking_delta, ChatCompletionRequest, ChatMessage};
use crate::model_runtime::{ModelRuntime, TaskOwner};
use crate::types::{InferenceParams, RequestLogRecord};

pub struct AppChatRequest {
    pub user_id: i64,
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub params: Option<InferenceParams>,
    /// Lets the caller stop this request with `ModelRuntime::cancel_chat`.
    pub request_id: Option<String>,
    /// Recorded as the log's API key prefix: "desktop" or "web".
    pub source: &'static str,
}

#[tracing::instrument(skip_all, fields(model = %req.model, num_messages = req.messages.len()), err)]
pub async fn run_app_chat(
    db: &Db,
    runtime: &ModelRuntime,
    req: AppChatRequest,
    on_delta: &(dyn Fn(&str) + Send + Sync),
) -> Result<serde_json::Value, String> {
    tracing::info!("chat request started");
    let AppChatRequest { user_id, model, messages, params, request_id, source } = req;
    let num_messages = messages.len();
    let input_text = messages
        .iter()
        .map(|message| format!("{}: {}", message.role, message.content.to_log_text()))
        .collect::<Vec<_>>()
        .join("\n");
    let request = ChatCompletionRequest {
        model: model.clone(),
        messages,
        temperature: params.as_ref().and_then(|p| p.temperature),
        max_tokens: params.as_ref().and_then(|p| p.max_tokens).or(Some(2048)),
        top_p: params.as_ref().and_then(|p| p.top_p),
        top_k: params.as_ref().and_then(|p| p.top_k),
        min_p: params.as_ref().and_then(|p| p.min_p),
        repeat_penalty: params.as_ref().and_then(|p| p.repeat_penalty),
        presence_penalty: params.as_ref().and_then(|p| p.presence_penalty),
        stop: params.as_ref().and_then(|p| p.stop.clone()),
        reasoning_effort: params.as_ref().and_then(|p| p.reasoning_effort.clone()),
        tools: None,
        tool_choice: None,
    };
    runtime
        .push_log(format!(
            "> chat  model=\"{}\"  messages={}  input=\"{}\"",
            model,
            num_messages,
            crate::truncate_log(&input_text, 120)
        ))
        .await;

    let log = |output_text: String, input_tokens: i64, output_tokens: i64, status_code: i64, error: Option<String>, metrics: (Option<i64>, Option<f64>)| {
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
            cached_tokens: metrics.0,
            tokens_per_second: metrics.1,
        });
    };

    let owner = TaskOwner::new(user_id, source, "/app/chat");
    let cancel = request_id.as_ref().map(|id| runtime.register_chat(id));
    // Text streamed so far, kept outside the request future so a stop can still return it.
    let partial = std::sync::Mutex::new(String::new());
    let thinking = std::sync::Mutex::new(String::new());
    let on_chunk = |chunk: &serde_json::Value| thinking.lock().unwrap().push_str(thinking_delta(chunk));
    let forward = |delta: &str| {
        partial.lock().unwrap().push_str(delta);
        on_delta(delta);
    };
    // Dropping the in-flight future closes the connection, which stops generation.
    let outcome = match &cancel {
        Some(notify) => tokio::select! {
            res = run_chat_with(db, runtime, request, &owner, Some(&forward), Some(&on_chunk)) => Some(res),
            _ = notify.notified() => None,
        },
        None => Some(run_chat_with(db, runtime, request, &owner, Some(&forward), Some(&on_chunk)).await),
    };
    if let Some(id) = &request_id {
        runtime.finish_chat(id);
    }
    let Some(outcome) = outcome else {
        let text = partial.lock().unwrap().clone();
        runtime
            .push_log(format!("< stopped by user  model=\"{}\"  partial_chars={}", model, text.chars().count()))
            .await;
        let output_tokens = partial_output_tokens(&text, &thinking.lock().unwrap());
        // Stopped before the model produced anything, e.g. while still queued.
        if output_tokens == 0 {
            return Err("Generation stopped.".into());
        }
        let input_tokens = token_estimate(&input_text);
        log(text.clone(), input_tokens, output_tokens, 200, None, (None, None));
        // Stopped while still thinking: the tokens are logged, but there is no reply to keep.
        if text.is_empty() {
            return Err("Generation stopped.".into());
        }
        return Ok(serde_json::json!({
            "text": text,
            "output_tokens": output_tokens,
            "input_tokens": input_tokens,
            "time_ms": 0,
            "finish_reason": "stopped",
        }));
    };
    let result = match outcome {
        Ok(result) => result,
        Err(err) => {
            runtime.push_log(format!("< 400 ERROR  {}", crate::truncate_log(&err, 160))).await;
            log(String::new(), token_estimate(&input_text), 0, 400, Some(err.clone()), (None, None));
            return Err(err);
        }
    };
    let finish_reason = result
        .response
        .choices
        .first()
        .and_then(|c| c.finish_reason.clone());
    runtime
        .push_log(format!(
            "< 200 OK  in={} out={} total={} cached={}  {}ms  {:.1} tok/s",
            result.input_tokens,
            result.output_tokens,
            result.input_tokens + result.output_tokens,
            result.cached_tokens.map_or_else(|| "-".to_string(), |n| n.to_string()),
            result.time_ms,
            result.speed()
        ))
        .await;
    log(result.output_text.clone(), result.input_tokens, result.output_tokens, 200, None, (result.cached_tokens, result.tokens_per_second));
    tracing::info!(output_tokens = result.output_tokens, time_ms = result.time_ms, "chat completed");
    Ok(serde_json::json!({
        "text": result.output_text,
        "output_tokens": result.output_tokens,
        "input_tokens": result.input_tokens,
        "time_ms": result.time_ms,
        "cached_tokens": result.cached_tokens,
        "tokens_per_second": result.tokens_per_second,
        "finish_reason": finish_reason,
    }))
}
