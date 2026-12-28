use crate::auth::{now_ts, token_estimate};
use crate::db::Db;
use crate::model_runtime::{ModelRuntime, TaskOwner};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
    /// none | minimal | low | medium | high | xhigh | max. Translated for each model in
    /// `reasoning::apply`; the runtime never sees it as is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// OpenAI function schemas, forwarded to llama-server untouched. llama-server needs
    /// `--jinja` to parse the model's calls back out (see model_runtime spawn args).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    /// Null or missing reads as empty text: OpenAI allows it on assistant turns, and mlx-lm
    /// answers `null` when the model wrote no text.
    #[serde(default, deserialize_with = "null_as_empty_content")]
    pub content: ChatMessageContent,
    /// Set on an assistant turn that called tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<serde_json::Value>>,
    /// Set on a `tool` turn, naming the call it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn new(role: impl Into<String>, content: ChatMessageContent) -> Self {
        Self {
            role: role.into(),
            content,
            tool_calls: None,
            tool_call_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChatMessageContent {
    Text(String),
    Parts(Vec<ChatContentPart>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatContentPart {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<ChatImageUrl>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatImageUrl {
    pub url: String,
}

impl Default for ChatMessageContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

fn null_as_empty_content<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<ChatMessageContent, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

impl ChatMessageContent {
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }

    pub fn is_effectively_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.trim().is_empty(),
            Self::Parts(parts) => parts.iter().all(|part| {
                part.text.as_deref().unwrap_or_default().trim().is_empty()
                    && part
                        .image_url
                        .as_ref()
                        .map(|image| image.url.trim().is_empty())
                        .unwrap_or(true)
            }),
        }
    }

    pub fn to_log_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part.kind.as_str() {
                    "text" => part.text.clone(),
                    "image_url" => part
                        .image_url
                        .as_ref()
                        .map(|_| "[image attachment]".to_string()),
                    other => Some(format!("[{other} content]")),
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCompletionResponse {
    pub id: String,
    pub object: String,
    pub created: i64,
    pub model: String,
    pub choices: Vec<ChatChoice>,
    pub usage: Option<ChatUsage>,
    /// llama.cpp's per-request `timings` (cache_n, predicted_per_second, ...). Read for
    /// metrics only; not sent back to API clients so the response shape stays OpenAI's.
    #[serde(default, skip_serializing)]
    pub timings: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatChoice {
    pub index: i64,
    pub message: ChatMessage,
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatUsage {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens_details: Option<serde_json::Value>,
    /// oMLX's decode speed. Read for metrics only, like `timings`.
    #[serde(default, skip_serializing)]
    pub generation_tokens_per_second: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct InferenceResult {
    pub response: ChatCompletionResponse,
    pub input_text: String,
    pub output_text: String,
    /// What the model thought before answering. Only for the request log.
    pub thinking: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub time_ms: i64,
    /// Prompt tokens reused from the KV cache, when the runtime reports it.
    pub cached_tokens: Option<i64>,
    /// Decode speed: the runtime's own figure when reported, else output tokens / wall time.
    pub tokens_per_second: Option<f64>,
}

impl InferenceResult {
    /// Tokens/s for logs: the runtime's figure, else output tokens over wall time.
    pub fn speed(&self) -> f64 {
        self.tokens_per_second.unwrap_or_else(|| wall_speed(self.output_tokens, self.time_ms))
    }

    /// The whole reply for the request log. `output_text` alone is empty when the model only
    /// called tools, which is most of what coding agents such as Claude Code get back.
    pub fn log_output(&self) -> String {
        let calls = self.response.choices.first().and_then(|c| c.message.tool_calls.as_deref());
        reply_log_text(&self.thinking, &self.output_text, calls.unwrap_or_default())
    }
}

fn reply_log_text(thinking: &str, text: &str, tool_calls: &[serde_json::Value]) -> String {
    let mut parts = Vec::new();
    if !thinking.trim().is_empty() {
        parts.push(format!("<thinking>\n{}\n</thinking>", thinking.trim()));
    }
    if !text.is_empty() {
        parts.push(text.to_string());
    }
    for call in tool_calls {
        let function = &call["function"];
        let arguments = function["arguments"].as_str().map_or_else(|| function["arguments"].to_string(), str::to_string);
        parts.push(format!("[tool call] {} {arguments}", function["name"].as_str().unwrap_or("?")));
    }
    parts.join("\n\n")
}

/// What a streaming model has written so far, to log a reply that never finishes.
#[derive(Default)]
pub struct PartialReply {
    pub text: String,
    thinking: String,
    tool_calls: Vec<serde_json::Value>,
}

impl PartialReply {
    pub fn push(&mut self, chunk: &serde_json::Value) {
        let delta = &chunk["choices"][0]["delta"];
        self.text.push_str(delta["content"].as_str().unwrap_or_default());
        self.thinking.push_str(thinking_delta(chunk));
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            merge_tool_call_delta(&mut self.tool_calls, call);
        }
    }

    pub fn log_output(&self) -> String {
        reply_log_text(&self.thinking, &self.text, &self.tool_calls)
    }

    pub fn output_tokens(&self) -> i64 {
        partial_output_tokens(&self.text, &self.thinking)
    }
}

fn wall_speed(output_tokens: i64, time_ms: i64) -> f64 {
    if time_ms > 0 { output_tokens as f64 * 1000.0 / time_ms as f64 } else { 0.0 }
}

/// Pull cached prompt tokens and decode speed out of a llama.cpp response.
pub fn runtime_metrics(response: &ChatCompletionResponse) -> (Option<i64>, Option<f64>) {
    let timings = response.timings.as_ref();
    let cached = timings
        .and_then(|t| t["cache_n"].as_i64())
        .or_else(|| {
            response.usage.as_ref()
                .and_then(|u| u.prompt_tokens_details.as_ref())
                .and_then(|d| d["cached_tokens"].as_i64())
        });
    let speed = timings
        .and_then(|t| t["predicted_per_second"].as_f64())
        .or_else(|| response.usage.as_ref().and_then(|u| u.generation_tokens_per_second))
        .filter(|v| v.is_finite() && *v > 0.0);
    (cached, speed)
}

#[tracing::instrument(skip_all, fields(model = %request.model, num_messages = request.messages.len()), err)]
pub async fn run_chat(
    db: &Db,
    runtime: &ModelRuntime,
    request: ChatCompletionRequest,
    owner: &TaskOwner,
) -> Result<InferenceResult, String> {
    run_chat_streaming(db, runtime, request, owner, None).await
}

/// Called with each newly generated piece of text while a local model is streaming.
pub type DeltaCallback<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// Like `run_chat`, but when `on_delta` is set, local models are queried with `stream: true`
/// and every text fragment is reported as it arrives. Remote (Claude) models are not
/// streamed and `on_delta` is never called for them.
#[tracing::instrument(skip_all, fields(model = %request.model, num_messages = request.messages.len()), err)]
pub async fn run_chat_streaming(
    db: &Db,
    runtime: &ModelRuntime,
    request: ChatCompletionRequest,
    owner: &TaskOwner,
    on_delta: Option<DeltaCallback<'_>>,
) -> Result<InferenceResult, String> {
    run_chat_with(db, runtime, request, owner, on_delta, None).await
}

/// Called with every OpenAI `chat.completion.chunk` object the local model streams, with
/// `model` already rewritten to the public model name. Used by the public streaming API so
/// tool-call and reasoning deltas reach the client unchanged.
pub type ChunkCallback<'a> = &'a (dyn Fn(&serde_json::Value) + Send + Sync);

fn validate_messages(messages: &[ChatMessage]) -> Result<(), String> {
    if messages.is_empty() {
        return Err("messages must contain at least one item".into());
    }
    for (index, message) in messages.iter().enumerate() {
        match message.role.as_str() {
            "system" | "user" | "assistant" | "tool" => {}
            _ => {
                return Err(format!(
                    "messages[{index}].role must be one of system, user, assistant, or tool"
                ))
            }
        }
        // An assistant turn may be an earlier empty reply or only call tools, and a tool
        // result may legitimately be empty; none is a malformed request.
        let may_be_empty = matches!(message.role.as_str(), "assistant" | "tool");
        if message.content.is_effectively_empty() && !may_be_empty {
            return Err(format!("messages[{index}].content must not be empty"));
        }
    }
    Ok(())
}

/// Like `run_chat_streaming`, but forwards raw stream chunks to `on_chunk` as well.
/// Remote (Claude) models are not streamed and call neither callback.
pub async fn run_chat_with(
    db: &Db,
    runtime: &ModelRuntime,
    request: ChatCompletionRequest,
    owner: &TaskOwner,
    on_delta: Option<DeltaCallback<'_>>,
    on_chunk: Option<ChunkCallback<'_>>,
) -> Result<InferenceResult, String> {
    tracing::info!("run_chat entered");
    if request.model.trim().is_empty() {
        return Err("model is required".into());
    }
    validate_messages(&request.messages)?;
    if let Some(temperature) = request.temperature {
        if !(0.0..=2.0).contains(&temperature) {
            return Err("temperature must be between 0 and 2".into());
        }
    }
    if request.max_tokens == Some(0) {
        return Err("max_tokens must be greater than 0".into());
    }
    if let Some(effort) = &request.reasoning_effort {
        crate::reasoning::validate(effort)?;
    }
    crate::limits::admit(db, runtime, owner)?;

    runtime.push_log(format!(
        "[{}] Generating...  (messages: {})",
        request.model,
        request.messages.len()
    )).await;

    if request.model.starts_with("claude-") {
        return run_anthropic_chat(db, &runtime.client, request).await;
    }

    let model = db
        .get_model_by_name(&request.model)?
        .or_else(|| {
            request
                .model
                .rsplit_once(':')
                .and_then(|(base, suffix)| suffix.parse::<u32>().ok().map(|_| base.to_string()))
                .and_then(|base| db.get_model_by_name(&base).ok().flatten())
        })
        .ok_or_else(|| {
            format!(
                "Unknown model '{}'. Import it before using chat completions.",
                request.model
            )
        })?;
    if model.status != "ready" {
        return Err(format!(
            "Model '{}' is not ready. Import a supported GGUF file or MLX folder.",
            model.name
        ));
    }

    let endpoint = runtime.endpoint_for(&request.model).await?;
    // Queue behind earlier requests for this model; held until the response is done.
    let _slot = runtime
        .acquire_slot(&request.model, owner, db.get_settings()?.queue_limits())
        .await?;
    let input_text = request
        .messages
        .iter()
        .map(|message| format!("{}: {}", message.role, message.content.to_log_text()))
        .collect::<Vec<_>>()
        .join("\n");

    // Logs keep what the client sent; the model may get a compacted version of it.
    let request = match runtime.context_policy(&request.model).await {
        Some(policy) => crate::compact::fit_request(db, runtime, &endpoint, request, policy, owner).await?,
        None => request,
    };
    let estimated_tokens = crate::compact::estimate(&request);

    let mut payload = runtime.prepare_chat_payload(&request.model, serde_json::to_value(&request).map_err(|e| e.to_string())?).await?;
    let t0 = std::time::Instant::now();
    let mut streamed: Option<ChatCompletionResponse> = None;
    let mut thinking = String::new();
    let body = if on_delta.is_some() || on_chunk.is_some() {
        payload["stream"] = serde_json::json!(true);
        payload["stream_options"] = serde_json::json!({ "include_usage": true });
        let response = runtime.client
            .post(endpoint)
            .json(&payload)
            .send()
            .await
            .map_err(|err| format!("Failed to call loaded model runtime: {err}"))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(runtime_error(status, &body));
        }
        let (response, streamed_thinking) = read_chat_stream(response, &request.model, on_delta, on_chunk).await?;
        streamed = Some(response);
        thinking = streamed_thinking;
        String::new()
    } else {
        let response = runtime.client
            .post(endpoint)
            .json(&payload)
            .send()
            .await
            .map_err(|err| format!("Failed to call loaded model runtime: {err}"))?;
        let status = response.status();
        let body = response.text().await.map_err(|err| err.to_string())?;
        if !status.is_success() {
            return Err(runtime_error(status, &body));
        }
        body
    };
    let time_ms = t0.elapsed().as_millis() as i64;

    let mut parsed: ChatCompletionResponse = match streamed {
        Some(parsed) => parsed,
        None => {
            let unexpected = |err| format!("Model runtime returned an unexpected response: {err}");
            let value: serde_json::Value = serde_json::from_str(&body).map_err(unexpected)?;
            thinking = thinking_in(&value["choices"][0]["message"]).to_string();
            serde_json::from_value(value).map_err(unexpected)?
        }
    };
    parsed.model = request.model.clone();
    let output_text = parsed
        .choices
        .first()
        .map(|choice| choice.message.content.to_log_text())
        .unwrap_or_default();
    let input_tokens = parsed
        .usage
        .as_ref()
        .map(|usage| usage.prompt_tokens)
        .unwrap_or_else(|| token_estimate(&input_text));
    if let Some(usage) = &parsed.usage {
        runtime.compactor.learn(&request.model, estimated_tokens, usage.prompt_tokens);
    }
    let output_tokens = parsed
        .usage
        .as_ref()
        .map(|usage| usage.completion_tokens)
        .unwrap_or_else(|| partial_output_tokens(&output_text, &thinking));
    if parsed.usage.is_none() {
        parsed.usage = Some(ChatUsage {
            prompt_tokens: input_tokens,
            completion_tokens: output_tokens,
            total_tokens: input_tokens + output_tokens,
            prompt_tokens_details: None,
            generation_tokens_per_second: None,
        });
    }
    let (cached_tokens, runtime_speed) = runtime_metrics(&parsed);
    let tokens_per_second = runtime_speed.or_else(|| (time_ms > 0).then(|| wall_speed(output_tokens, time_ms)));

    tracing::info!(
        input_tokens,
        output_tokens,
        time_ms,
        "run_chat completed (local)"
    );
    Ok(InferenceResult {
        response: parsed,
        input_text,
        output_text,
        thinking,
        input_tokens,
        output_tokens,
        time_ms,
        cached_tokens,
        tokens_per_second,
    })
}

/// The message of a model runtime's error reply: llama-server and oMLX both wrap it in
/// OpenAI's `{"error": {"message": ...}}`.
fn runtime_error(status: reqwest::StatusCode, body: &str) -> String {
    let message = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| v["error"]["message"].as_str().map(str::to_string));
    match message {
        Some(message) if !message.trim().is_empty() => message,
        _ if body.trim().is_empty() => format!("Model runtime returned {status}"),
        _ => body.to_string(),
    }
}

/// The thinking text in a streamed chunk: llama-server sends it as `reasoning_content`,
/// mlx-lm as `reasoning`. It never reaches `on_delta`.
pub fn thinking_delta(chunk: &serde_json::Value) -> &str {
    thinking_in(&chunk["choices"][0]["delta"])
}

fn thinking_in(message: &serde_json::Value) -> &str {
    message["reasoning_content"].as_str().or_else(|| message["reasoning"].as_str()).unwrap_or("")
}

/// Estimated output tokens of a reply that ended without a usage report (stopped, client gone,
/// failed). Thinking counts as output, as it does in the runtimes' own `completion_tokens`.
fn partial_output_tokens(text: &str, thinking: &str) -> i64 {
    if text.is_empty() && thinking.is_empty() { 0 } else { token_estimate(&format!("{thinking}{text}")) }
}

/// Consume an OpenAI-style SSE chat stream, forwarding text deltas and folding the chunks
/// into the same response shape a non-streaming call would have produced. Also returns the
/// thinking text, for estimating tokens when the runtime reports no usage.
async fn read_chat_stream(
    mut response: reqwest::Response,
    model: &str,
    on_delta: Option<DeltaCallback<'_>>,
    on_chunk: Option<ChunkCallback<'_>>,
) -> Result<(ChatCompletionResponse, String), String> {
    let mut pending: Vec<u8> = Vec::new();
    let mut text = String::new();
    let mut thinking = String::new();
    let mut tool_calls: Vec<serde_json::Value> = Vec::new();
    let mut finish_reason: Option<String> = None;
    let mut usage: Option<ChatUsage> = None;
    let mut timings: Option<serde_json::Value> = None;
    let mut id = String::new();
    'stream: while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| format!("Model runtime stream failed: {err}"))?
    {
        pending.extend_from_slice(&chunk);
        while let Some(pos) = pending.iter().position(|b| *b == b'\n') {
            let line_bytes: Vec<u8> = pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let Some(data) = line.trim().strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                break 'stream;
            }
            let Ok(mut value) = serde_json::from_str::<serde_json::Value>(data) else { continue };
            if let Some(on_chunk) = on_chunk {
                value["model"] = serde_json::json!(model);
                on_chunk(&value);
            }
            thinking.push_str(thinking_delta(&value));
            if id.is_empty() {
                if let Some(v) = value["id"].as_str() {
                    id = v.to_string();
                }
            }
            if let Some(choice) = value["choices"].get(0) {
                if let Some(delta) = choice["delta"]["content"].as_str() {
                    if !delta.is_empty() {
                        text.push_str(delta);
                        if let Some(on_delta) = on_delta {
                            on_delta(delta);
                        }
                    }
                }
                if let Some(calls) = choice["delta"]["tool_calls"].as_array() {
                    for call in calls {
                        merge_tool_call_delta(&mut tool_calls, call);
                    }
                }
                if let Some(reason) = choice["finish_reason"].as_str() {
                    finish_reason = Some(reason.to_string());
                }
            }
            if let Some(u) = value.get("usage").filter(|u| u.is_object()) {
                usage = Some(ChatUsage {
                    prompt_tokens: u["prompt_tokens"].as_i64().unwrap_or(0),
                    completion_tokens: u["completion_tokens"].as_i64().unwrap_or(0),
                    total_tokens: u["total_tokens"].as_i64().unwrap_or(0),
                    prompt_tokens_details: u.get("prompt_tokens_details").filter(|d| d.is_object()).cloned(),
                    generation_tokens_per_second: u["generation_tokens_per_second"].as_f64(),
                });
            }
            if let Some(t) = value.get("timings").filter(|t| t.is_object()) {
                timings = Some(t.clone());
            }
        }
    }
    let mut message = ChatMessage::new("assistant", ChatMessageContent::Text(text));
    if !tool_calls.is_empty() {
        message.tool_calls = Some(tool_calls);
    }
    let response = ChatCompletionResponse {
        id,
        object: "chat.completion".into(),
        created: now_ts(),
        model: model.to_string(),
        choices: vec![ChatChoice {
            index: 0,
            message,
            finish_reason,
        }],
        usage,
        timings,
    };
    Ok((response, thinking))
}

/// Fold one streamed `delta.tool_calls[]` entry into the complete calls collected so far.
/// The first fragment of a call carries its `id`, `type` and `function.name`; later
/// fragments for the same `index` only append to `function.arguments`.
fn merge_tool_call_delta(calls: &mut Vec<serde_json::Value>, delta: &serde_json::Value) {
    let index = delta["index"].as_u64().unwrap_or(calls.len() as u64) as usize;
    while calls.len() <= index {
        calls.push(serde_json::json!({
            "id": "",
            "type": "function",
            "function": { "name": "", "arguments": "" }
        }));
    }
    let call = &mut calls[index];
    if let Some(id) = delta["id"].as_str() {
        call["id"] = serde_json::json!(id);
    }
    if let Some(kind) = delta["type"].as_str() {
        call["type"] = serde_json::json!(kind);
    }
    if let Some(name) = delta["function"]["name"].as_str() {
        let joined = format!("{}{}", call["function"]["name"].as_str().unwrap_or(""), name);
        call["function"]["name"] = serde_json::json!(joined);
    }
    if let Some(args) = delta["function"]["arguments"].as_str() {
        let joined = format!("{}{}", call["function"]["arguments"].as_str().unwrap_or(""), args);
        call["function"]["arguments"] = serde_json::json!(joined);
    }
}

/// Convert OpenAI-style message content to the format Anthropic's Messages API expects.
/// Plain text is passed through unchanged. Multi-part content has `image_url` parts
/// (which carry `data:<mime>;base64,<data>` URLs) converted to Anthropic's `image/source`
/// shape; all other part types are forwarded as-is.
fn content_to_anthropic(content: &ChatMessageContent) -> serde_json::Value {
    match content {
        ChatMessageContent::Text(text) => serde_json::Value::String(text.clone()),
        ChatMessageContent::Parts(parts) => {
            let converted: Vec<serde_json::Value> = parts
                .iter()
                .map(|part| match part.kind.as_str() {
                    "image_url" => {
                        let url = part
                            .image_url
                            .as_ref()
                            .map(|u| u.url.as_str())
                            .unwrap_or("");
                        // data:<media_type>;base64,<data>  →  Anthropic base64 image block
                        if let Some(rest) = url.strip_prefix("data:") {
                            if let Some((mime_base, data)) = rest.split_once(',') {
                                if let Some(media_type) = mime_base.strip_suffix(";base64") {
                                    return serde_json::json!({
                                        "type": "image",
                                        "source": {
                                            "type": "base64",
                                            "media_type": media_type,
                                            "data": data
                                        }
                                    });
                                }
                            }
                        }
                        // Plain URL fallback
                        serde_json::json!({
                            "type": "image",
                            "source": { "type": "url", "url": url }
                        })
                    }
                    _ => serde_json::json!({
                        "type": "text",
                        "text": part.text.as_deref().unwrap_or("")
                    }),
                })
                .collect();
            serde_json::Value::Array(converted)
        }
    }
}

/// The conversation for Anthropic's `messages`; system turns go in its top-level field.
/// Empty assistant turns are left out because Anthropic refuses them.
fn anthropic_messages(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    messages
        .iter()
        .filter(|m| m.role != "system")
        .filter(|m| m.role != "assistant" || !m.content.is_effectively_empty())
        .map(|m| serde_json::json!({ "role": m.role, "content": content_to_anthropic(&m.content) }))
        .collect()
}

#[tracing::instrument(skip_all, fields(model = %request.model, num_messages = request.messages.len()), err)]
async fn run_anthropic_chat(
    db: &Db,
    client: &reqwest::Client,
    request: ChatCompletionRequest,
) -> Result<InferenceResult, String> {
    tracing::info!("run_anthropic_chat entered");
    let api_key = db.get_settings().ok()
        .and_then(|s| s.anthropic_api_key)
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| {
            "Anthropic API key not configured. Set it in the desktop app settings."
                .to_string()
        })?;

    // Separate system messages (Anthropic takes them as a top-level field)
    let system_prompt: Option<String> = request
        .messages
        .iter()
        .filter(|m| m.role == "system")
        .map(|m| m.content.to_log_text())
        .collect::<Vec<_>>()
        .join("\n")
        .pipe_some();

    let messages = anthropic_messages(&request.messages);

    let mut body = serde_json::json!({
        "model": request.model,
        "max_tokens": request.max_tokens.unwrap_or(4096),
        "messages": messages,
    });
    if let Some(system) = system_prompt {
        body["system"] = serde_json::Value::String(system);
    }
    if let Some(temp) = request.temperature {
        body["temperature"] = serde_json::Value::from(temp);
    }
    if let Some(top_p) = request.top_p {
        body["top_p"] = serde_json::Value::from(top_p);
    }
    if let Some(top_k) = request.top_k {
        body["top_k"] = serde_json::Value::from(top_k);
    }
    if let Some(stop) = &request.stop {
        if !stop.is_empty() {
            body["stop_sequences"] = serde_json::json!(stop);
        }
    }
    if let Some(effort) = request
        .reasoning_effort
        .as_deref()
        .and_then(|effort| crate::reasoning::claude_effort(&request.model, effort))
    {
        body["output_config"] = serde_json::json!({ "effort": effort });
    }

    let t0 = std::time::Instant::now();
    let response = client
        .post("https://api.anthropic.com/v1/messages")
        .header("x-api-key", &api_key)
        .header("anthropic-version", "2023-06-01")
        .json(&body)
        .send()
        .await
        .map_err(|err| format!("Failed to reach Anthropic API: {err}"))?;

    let status = response.status();
    let body_text = response.text().await.map_err(|err| err.to_string())?;
    let time_ms = t0.elapsed().as_millis() as i64;
    if !status.is_success() {
        let msg = serde_json::from_str::<serde_json::Value>(&body_text)
            .ok()
            .and_then(|v| v["error"]["message"].as_str().map(String::from))
            .unwrap_or(body_text);
        return Err(format!("Anthropic API error: {msg}"));
    }

    #[derive(Deserialize)]
    struct AnthropicContent {
        #[serde(rename = "type")]
        kind: String,
        text: Option<String>,
    }
    #[derive(Deserialize)]
    struct AnthropicUsage {
        input_tokens: i64,
        output_tokens: i64,
    }
    #[derive(Deserialize)]
    struct AnthropicResponse {
        id: String,
        content: Vec<AnthropicContent>,
        usage: AnthropicUsage,
    }

    let parsed: AnthropicResponse = serde_json::from_str(&body_text)
        .map_err(|err| format!("Anthropic returned unexpected response: {err}"))?;

    let output_text = parsed
        .content
        .iter()
        .find(|c| c.kind == "text")
        .and_then(|c| c.text.clone())
        .unwrap_or_default();

    let input_text = request
        .messages
        .iter()
        .map(|m| format!("{}: {}", m.role, m.content.to_log_text()))
        .collect::<Vec<_>>()
        .join("\n");

    let input_tokens = parsed.usage.input_tokens;
    let output_tokens = parsed.usage.output_tokens;

    let chat_response = ChatCompletionResponse {
        id: parsed.id,
        object: "chat.completion".into(),
        created: now_ts(),
        model: request.model,
        choices: vec![ChatChoice {
            index: 0,
            message: ChatMessage::new("assistant", ChatMessageContent::text(output_text.clone())),
            finish_reason: Some("stop".into()),
        }],
        usage: Some(ChatUsage {
            prompt_tokens: input_tokens,
            completion_tokens: output_tokens,
            total_tokens: input_tokens + output_tokens,
            prompt_tokens_details: None,
            generation_tokens_per_second: None,
        }),
        timings: None,
    };

    tracing::info!(
        input_tokens,
        output_tokens,
        time_ms,
        "run_anthropic_chat completed"
    );
    Ok(InferenceResult {
        response: chat_response,
        input_text,
        output_text,
        thinking: String::new(),
        input_tokens,
        output_tokens,
        time_ms,
        cached_tokens: None,
        tokens_per_second: (time_ms > 0).then(|| wall_speed(output_tokens, time_ms)),
    })
}

/// Converts a non-empty String into Some(String), empty into None.
trait PipeSome {
    fn pipe_some(self) -> Option<String>;
}
impl PipeSome for String {
    fn pipe_some(self) -> Option<String> {
        if self.is_empty() {
            None
        } else {
            Some(self)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_is_read_from_both_runtimes_and_counted_as_output() {
        let chunk = |key: &str| serde_json::json!({"choices":[{"delta":{ key: "let me think" }}]});
        assert_eq!(thinking_delta(&chunk("reasoning_content")), "let me think");
        assert_eq!(thinking_delta(&chunk("reasoning")), "let me think");
        assert_eq!(thinking_delta(&chunk("content")), "");
        assert_eq!(thinking_delta(&serde_json::json!({"choices":[]})), "");
        assert_eq!(partial_output_tokens("", ""), 0);
        assert_eq!(partial_output_tokens("", "12345678"), 2);
        assert_eq!(partial_output_tokens("1234", "12345678"), 3);
    }

    #[test]
    fn a_reply_that_only_calls_tools_is_still_logged() {
        let mut reply = PartialReply::default();
        for delta in [
            serde_json::json!({"reasoning_content": "Look at the files."}),
            serde_json::json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "Bash", "arguments": "{\"command\":"}}]}),
            serde_json::json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"ls\"}"}}]}),
        ] {
            reply.push(&serde_json::json!({"choices": [{"delta": delta}]}));
        }
        assert_eq!(reply.text, "");
        assert_eq!(reply.log_output(), "<thinking>\nLook at the files.\n</thinking>\n\n[tool call] Bash {\"command\":\"ls\"}");
        assert_eq!(reply_log_text("", "Hi", &[]), "Hi");
    }

    #[test]
    fn streamed_tool_call_fragments_fold_into_complete_calls() {
        let mut calls = Vec::new();
        for delta in [
            serde_json::json!({"index":0,"id":"call_1","type":"function","function":{"name":"get_weather","arguments":""}}),
            serde_json::json!({"index":0,"function":{"arguments":"{\"city\":"}}),
            serde_json::json!({"index":1,"id":"call_2","type":"function","function":{"name":"now","arguments":"{}"}}),
            serde_json::json!({"index":0,"function":{"arguments":"\"Taipei\"}"}}),
        ] {
            merge_tool_call_delta(&mut calls, &delta);
        }
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["id"], "call_1");
        assert_eq!(calls[0]["function"]["name"], "get_weather");
        assert_eq!(calls[0]["function"]["arguments"], "{\"city\":\"Taipei\"}");
        assert_eq!(calls[1]["function"]["name"], "now");
    }

    fn message(value: serde_json::Value) -> ChatMessage {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn runtime_errors_show_their_message() {
        let status = reqwest::StatusCode::BAD_REQUEST;
        assert_eq!(runtime_error(status, r#"{"error":{"message":"Prompt is too long: 9 tokens > 8"}}"#), "Prompt is too long: 9 tokens > 8");
        assert_eq!(runtime_error(status, "plain"), "plain");
        assert!(runtime_error(status, " ").contains("400"));
    }

    /// mlx-lm answers `"content": null` when the model wrote no text, e.g. when thinking used
    /// up max_tokens or the reply only calls tools.
    #[test]
    fn runtime_reply_without_text_is_an_empty_reply_not_an_error() {
        for message in [
            serde_json::json!({"role":"assistant","content":null,"reasoning":"let me think"}),
            serde_json::json!({"role":"assistant"}),
        ] {
            let body = serde_json::json!({
                "id":"chatcmpl-1","object":"chat.completion","created":1,"model":"m",
                "choices":[{"index":0,"message":message,"finish_reason":"length"}],
                "usage":{"prompt_tokens":3,"completion_tokens":5,"total_tokens":8}
            })
            .to_string();
            let parsed: ChatCompletionResponse = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed.choices[0].message.content.to_log_text(), "");
            // Clients get a string, as they do when a streamed reply is empty.
            assert_eq!(serde_json::to_value(&parsed).unwrap()["choices"][0]["message"]["content"], "");
        }
    }

    #[test]
    fn history_may_hold_empty_assistant_turns_but_not_empty_user_turns() {
        let user = message(serde_json::json!({"role":"user","content":"hi"}));
        for content in [serde_json::json!(""), serde_json::json!(null), serde_json::json!([])] {
            let empty = |role: &str| message(serde_json::json!({"role":role,"content":content}));
            assert!(validate_messages(&[user.clone(), empty("assistant"), user.clone()]).is_ok());
            assert!(validate_messages(&[empty("tool")]).is_ok());
            assert_eq!(
                validate_messages(&[user.clone(), empty("user")]).unwrap_err(),
                "messages[1].content must not be empty"
            );
            assert!(validate_messages(&[empty("system")]).is_err());
        }
    }

    /// Anthropic refuses empty turns, so they are left out of requests to Claude models.
    #[test]
    fn claude_requests_leave_out_empty_assistant_turns() {
        let sent = anthropic_messages(&[
            message(serde_json::json!({"role":"system","content":"be brief"})),
            message(serde_json::json!({"role":"user","content":"hi"})),
            message(serde_json::json!({"role":"assistant","content":null})),
            message(serde_json::json!({"role":"user","content":"again"})),
        ]);
        assert_eq!(sent, vec![
            serde_json::json!({"role":"user","content":"hi"}),
            serde_json::json!({"role":"user","content":"again"}),
        ]);
    }
}
