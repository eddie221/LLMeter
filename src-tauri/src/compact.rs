//! Compacting long conversations before they reach a local model.
//!
//! When a request is estimated to fill `compact_percent` of the model's context window, the
//! model itself summarizes the conversation, and the older messages are replaced by that
//! summary; the most recent ones stay as they are. API clients send the whole history every
//! time, so summaries are remembered (in memory, per user, until the model is ejected) by the
//! messages they replace and used again for later requests of the same conversation.
//! Works the same for llama-server and mlx-lm because it only changes the request.

use crate::auth::now_ts;
use crate::db::Db;
use crate::inference::{ChatCompletionRequest, ChatCompletionResponse, ChatMessage, ChatMessageContent};
use crate::model_runtime::{ModelRuntime, TaskOwner};
use crate::types::RequestLogRecord;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

pub const MIN_PERCENT: u32 = 30;
pub const MAX_PERCENT: u32 = 90;
/// Start of the error for a prompt over the limit. "prompt is too long" is the wording
/// Anthropic's API uses, which clients such as Claude Code know how to handle.
pub const TOO_LONG_ERROR: &str = "prompt is too long";
const MAX_SUMMARIES: usize = 32;
/// Until a model has answered once, compact as if the estimate were a little low, and refuse
/// only prompts that are too long even if it is well over the real count.
const DEFAULT_SCALE: f64 = 1.1;
const UNSURE_REFUSE_SCALE: f64 = 0.8;

const INSTRUCTION: &str = "The conversation is about to exceed the context window, so its older part will be replaced by your summary. \
Write that summary now, in the language of the conversation. Keep everything needed to continue: the user's goals and explicit instructions, \
decisions made and why, facts, names, numbers, file paths, code and commands that still matter, results of tool calls, what is done, and what is still open. \
Leave out small talk and superseded attempts. Do not answer the messages above, do not call any tool, do not continue the task, and reply with the summary only.";
const SUMMARY_INTRO: &str = "[Earlier messages of this conversation were compacted to save context. Summary of them:]";
const SUMMARY_END: &str = "[End of summary. The conversation continues below.]";

/// What applies to one loaded model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextPolicy {
    /// Context window in tokens.
    pub window: u32,
    /// Compact at this share of the window. `None` = off.
    pub percent: Option<u32>,
    /// Refuse prompts over the window here, because the engine has no limit of its own (mlx-lm).
    pub enforce: bool,
}

impl ContextPolicy {
    fn threshold(&self) -> Option<f64> {
        self.percent.map(|p| self.window as f64 * p as f64 / 100.0)
    }
}

pub fn validate_percent(percent: Option<u32>) -> Result<(), String> {
    match percent {
        Some(p) if !(MIN_PERCENT..=MAX_PERCENT).contains(&p) => Err(format!("Compact must be between {MIN_PERCENT} and {MAX_PERCENT} percent of the context window.")),
        _ => Ok(()),
    }
}

struct Summary {
    user_id: i64,
    /// How many messages after the leading system messages it replaces, and their hash.
    count: usize,
    hash: u64,
    text: String,
}

#[derive(Default)]
struct ModelState {
    /// Real prompt tokens per estimated token, learned from the last answered request.
    scale: Option<f64>,
    summaries: VecDeque<Summary>,
}

/// Summaries and token scales of the loaded models, by runtime name.
#[derive(Clone, Default)]
pub struct Compactor {
    models: Arc<Mutex<HashMap<String, ModelState>>>,
}

impl Compactor {
    pub fn forget(&self, model: &str) {
        self.models.lock().unwrap().remove(model);
    }

    fn scale(&self, model: &str) -> Option<f64> {
        self.models.lock().unwrap().get(model).and_then(|m| m.scale)
    }

    /// Learn how many real tokens the estimate stands for from an answered request.
    pub fn learn(&self, model: &str, estimate: f64, prompt_tokens: i64) {
        // Short prompts are mostly chat template and would skew it.
        if estimate >= 200.0 && prompt_tokens > 0 {
            let scale = (prompt_tokens as f64 / estimate).clamp(0.25, 4.0);
            self.models.lock().unwrap().entry(model.to_string()).or_default().scale = Some(scale);
        }
    }

    fn remember(&self, model: &str, summary: Summary) {
        let mut models = self.models.lock().unwrap();
        let list = &mut models.entry(model.to_string()).or_default().summaries;
        list.push_back(summary);
        while list.len() > MAX_SUMMARIES {
            list.pop_front();
        }
    }

    /// The summary covering the most messages of this conversation.
    fn find(&self, model: &str, user_id: i64, hashes: &[u64]) -> Option<(usize, String)> {
        let models = self.models.lock().unwrap();
        models
            .get(model)?
            .summaries
            .iter()
            .filter(|s| s.user_id == user_id && s.count < hashes.len() && hashes[s.count] == s.hash)
            .max_by_key(|s| s.count)
            .map(|s| (s.count, s.text.clone()))
    }
}

/// Rough tokens of a text: 4 ASCII characters, or a bit over one CJK character, per token.
fn text_tokens(text: &str) -> f64 {
    let ascii = text.bytes().filter(u8::is_ascii).count();
    let other = text.chars().count() - ascii;
    ascii as f64 / 4.0 + other as f64 * 0.8
}

fn message_tokens(message: &ChatMessage) -> f64 {
    let images = match &message.content {
        ChatMessageContent::Parts(parts) => parts.iter().filter(|p| p.kind == "image_url").count(),
        _ => 0,
    };
    let calls = message.tool_calls.as_ref().map_or(0.0, |c| text_tokens(&serde_json::to_string(c).unwrap_or_default()));
    4.0 + text_tokens(&message.content.to_log_text()) + calls + images as f64 * 1000.0
}

/// Unscaled token estimate of a whole request, tools included.
pub fn estimate(request: &ChatCompletionRequest) -> f64 {
    let tools = request.tools.as_ref().map_or(0.0, |t| text_tokens(&serde_json::to_string(t).unwrap_or_default()));
    tools + request.messages.iter().map(message_tokens).sum::<f64>()
}

/// `result[n]` is the hash of the first `n` messages.
fn prefix_hashes(messages: &[ChatMessage]) -> Vec<u64> {
    let mut hasher = DefaultHasher::new();
    let mut hashes = vec![hasher.finish()];
    for message in messages {
        serde_json::to_string(message).unwrap_or_default().hash(&mut hasher);
        hashes.push(hasher.finish());
    }
    hashes
}

/// Puts `text` in front of a user message.
fn prepend(message: &mut ChatMessage, text: &str) {
    match &mut message.content {
        ChatMessageContent::Text(old) => *old = format!("{text}\n\n{old}"),
        ChatMessageContent::Parts(parts) => {
            if let Ok(part) = serde_json::from_value(serde_json::json!({ "type": "text", "text": text })) {
                parts.insert(0, part);
            }
        }
    }
}

/// System messages, the summary, then the messages it does not cover.
fn with_summary(system: &[ChatMessage], summary: &str, rest: &[ChatMessage]) -> Vec<ChatMessage> {
    let text = format!("{SUMMARY_INTRO}\n\n{summary}\n\n{SUMMARY_END}");
    let mut messages = system.to_vec();
    let mut rest = rest.to_vec();
    // Some chat templates insist that user and assistant take turns.
    match rest.first_mut().filter(|m| m.role == "user") {
        Some(first) => prepend(first, &text),
        None => messages.push(ChatMessage::new("user", ChatMessageContent::text(text))),
    }
    messages.append(&mut rest);
    messages
}

/// Where the kept messages start: as many of the last ones as fit in `budget` estimated
/// tokens, at least one, and never a tool result apart from the call it answers.
/// 0 means there is nothing older to compact.
fn split_point(messages: &[ChatMessage], budget: f64) -> usize {
    let mut start = messages.len();
    let mut used = 0.0;
    while start > 0 {
        used += message_tokens(&messages[start - 1]);
        if used > budget {
            break;
        }
        start -= 1;
    }
    let from = start.min(messages.len().saturating_sub(1));
    (from..messages.len())
        .find(|&i| messages[i].role != "tool")
        .or_else(|| (0..from).rev().find(|&i| messages[i].role != "tool"))
        .unwrap_or(0)
}

/// The conversation followed by the request for a summary.
fn summary_messages(mut messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    match messages.last_mut().filter(|m| m.role == "user") {
        Some(last) => match &mut last.content {
            ChatMessageContent::Text(text) => *text = format!("{text}\n\n{INSTRUCTION}"),
            ChatMessageContent::Parts(parts) => {
                if let Ok(part) = serde_json::from_value(serde_json::json!({ "type": "text", "text": INSTRUCTION })) {
                    parts.push(part);
                }
            }
        },
        None => messages.push(ChatMessage::new("user", ChatMessageContent::text(INSTRUCTION))),
    }
    messages
}

/// Applies the model's context policy to a request that already holds its slot: reuses or
/// makes a summary, and refuses prompts that still do not fit. A failed summary does not
/// fail a request that fits without it.
pub async fn fit_request(
    db: &Db,
    runtime: &ModelRuntime,
    endpoint: &str,
    mut request: ChatCompletionRequest,
    policy: ContextPolicy,
    owner: &TaskOwner,
) -> Result<ChatCompletionRequest, String> {
    let model = request.model.clone();
    let compactor = &runtime.compactor;
    let scale = compactor.scale(&model).unwrap_or(DEFAULT_SCALE);
    if let Some(threshold) = policy.threshold() {
        let original = std::mem::take(&mut request.messages);
        let head = original.iter().take_while(|m| m.role == "system").count();
        let (system, talk) = original.split_at(head);
        let hashes = prefix_hashes(talk);
        let known = compactor.find(&model, owner.user_id, &hashes);
        let covered = known.as_ref().map_or(0, |(count, _)| *count);
        request.messages = match &known {
            Some((count, text)) => with_summary(system, text, &talk[*count..]),
            None => original.clone(),
        };
        let before = estimate(&request) * scale;
        if before >= threshold {
            // Keep about a quarter of the window, less when compacting starts early.
            let keep = (policy.window as f64 * 0.25).min(threshold / 2.0) / scale;
            let cut = covered + split_point(&talk[covered..], keep);
            if cut > covered {
                runtime.push_log(format!("[{model}] Compacting: about {before:.0} of {} context tokens in use", policy.window)).await;
                match summarize(db, runtime, endpoint, &request, system, known.as_ref().map(|(_, t)| t.as_str()), &talk[covered..cut], policy, scale, owner).await {
                    Ok(text) => {
                        request.messages = with_summary(system, &text, &talk[cut..]);
                        compactor.remember(&model, Summary { user_id: owner.user_id, count: cut, hash: hashes[cut], text });
                        runtime.push_log(format!("[{model}] Compacted {cut} earlier messages; now about {:.0} tokens", estimate(&request) * scale)).await;
                    }
                    Err(err) => runtime.push_log(format!("[{model}] Compacting failed, sending the conversation as it is: {err}")).await,
                }
            }
        }
    }
    let tokens = estimate(&request) * compactor.scale(&model).unwrap_or(UNSURE_REFUSE_SCALE);
    if policy.enforce && tokens > policy.window as f64 {
        return Err(format!("{TOO_LONG_ERROR}: about {tokens:.0} tokens > {} maximum, the context length this model was loaded with.", policy.window));
    }
    Ok(request)
}

#[allow(clippy::too_many_arguments)]
async fn summarize(
    db: &Db,
    runtime: &ModelRuntime,
    endpoint: &str,
    current: &ChatCompletionRequest,
    system: &[ChatMessage],
    previous: Option<&str>,
    older: &[ChatMessage],
    policy: ContextPolicy,
    scale: f64,
    owner: &TaskOwner,
) -> Result<String, String> {
    let max_tokens = (policy.window / 16).clamp(256, 4096);
    let room = (policy.window.saturating_sub(max_tokens) as f64) * 0.95 / scale;
    let mut ask = current.clone();
    ask.max_tokens = Some(max_tokens);
    ask.stop = None;
    ask.temperature = Some(0.2);
    ask.reasoning_effort = Some("none".into());
    ask.tool_choice = None;
    // The whole conversation as it is, tools too, continues what the engine has in its KV
    // cache, so only the new messages and the instruction have to be read.
    ask.messages = summary_messages(current.messages.clone());
    if estimate(&ask) <= room {
        match ask_model(db, runtime, endpoint, &ask, older.len(), owner).await {
            Ok(text) => return Ok(text),
            Err(err) => runtime.push_log(format!("[{}] Summary attempt failed ({err}); trying with the older messages only", ask.model)).await,
        }
    }
    // Too long for that, or the model answered with a tool call: only the older messages,
    // without tools, leaving out the oldest ones when even those do not fit.
    ask.tools = None;
    let mut from = 0;
    loop {
        let part = &older[from..];
        ask.messages = summary_messages(match previous {
            Some(text) => with_summary(system, text, part),
            None => system.iter().chain(part).cloned().collect(),
        });
        if estimate(&ask) <= room {
            break;
        }
        from = (from + 1..older.len()).find(|&i| older[i].role != "tool").ok_or("a single message is larger than the context window")?;
    }
    ask_model(db, runtime, endpoint, &ask, older.len(), owner).await
}

async fn ask_model(db: &Db, runtime: &ModelRuntime, endpoint: &str, ask: &ChatCompletionRequest, count: usize, owner: &TaskOwner) -> Result<String, String> {
    let payload = runtime.prepare_chat_payload(&ask.model, serde_json::to_value(ask).map_err(|e| e.to_string())?).await?;
    let started = std::time::Instant::now();
    let response = runtime.client.post(endpoint).json(&payload).send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    let body = response.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("{status} {}", crate::truncate_log(&body, 200)));
    }
    let parsed: ChatCompletionResponse = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let text = parsed.choices.first().map(|c| c.message.content.to_log_text()).unwrap_or_default().trim().to_string();
    // The summary costs real tokens, so it is metered like any other request.
    let (cached_tokens, tokens_per_second) = crate::inference::runtime_metrics(&parsed);
    let usage = parsed.usage.as_ref();
    let output_tokens = usage.map_or_else(|| crate::auth::token_estimate(&text), |u| u.completion_tokens);
    let elapsed = started.elapsed().as_secs_f64();
    let _ = db.add_log(&RequestLogRecord {
        id: 0,
        user_id: owner.user_id,
        username: None,
        display_name: None,
        api_key_prefix: owner.source.clone(),
        endpoint: format!("{} (compact)", owner.endpoint),
        model: Some(ask.model.clone()),
        input_text: format!("[Compact: summarize {count} earlier messages]"),
        output_text: text.clone(),
        input_tokens: usage.map_or(0, |u| u.prompt_tokens),
        output_tokens,
        status_code: 200,
        error_message: None,
        created_at: now_ts(),
        cached_tokens,
        tokens_per_second: tokens_per_second.or((elapsed > 0.0).then(|| output_tokens as f64 / elapsed)),
    });
    if let Some(usage) = usage {
        runtime.compactor.learn(&ask.model, estimate(ask), usage.prompt_tokens);
    }
    if text.is_empty() {
        return Err("the model wrote no summary".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(role: &str, text: &str) -> ChatMessage {
        ChatMessage::new(role, ChatMessageContent::text(text))
    }

    #[test]
    fn split_keeps_tool_results_with_their_call() {
        let long = "x".repeat(400);
        let talk = [message("user", &long), message("assistant", &long), message("tool", &long), message("tool", &long), message("assistant", "ok"), message("user", "next")];
        // The budget would start at a tool result: move on to the next turn.
        assert_eq!(split_point(&talk, 220.0), 4);
        assert_eq!(split_point(&talk, 1.0), 5);
        assert_eq!(split_point(&talk, 1e9), 0);
        // Ending in tool results: go back to the call.
        assert_eq!(split_point(&talk[..4], 1.0), 1);
        assert_eq!(split_point(&talk[..1], 1.0), 0);
    }

    #[test]
    fn summary_goes_after_system_and_keeps_turns_alternating() {
        let system = [message("system", "S")];
        let merged = with_summary(&system, "SUM", &[message("user", "hi")]);
        assert_eq!(merged.len(), 2);
        assert!(merged[1].content.to_log_text().contains("SUM") && merged[1].content.to_log_text().ends_with("hi"));
        let separate = with_summary(&system, "SUM", &[message("assistant", "a")]);
        assert_eq!(separate.iter().map(|m| m.role.as_str()).collect::<Vec<_>>(), ["system", "user", "assistant"]);
        let asked = summary_messages(vec![message("user", "q")]);
        assert_eq!(asked.len(), 1);
        assert_eq!(summary_messages(vec![message("user", "q"), message("tool", "r")]).len(), 3);
    }

    #[test]
    fn summaries_match_only_the_same_user_and_conversation() {
        let talk: Vec<_> = (0..4).map(|i| message("user", &i.to_string())).collect();
        let hashes = prefix_hashes(&talk);
        let c = Compactor::default();
        c.remember("m", Summary { user_id: 1, count: 1, hash: hashes[1], text: "one".into() });
        c.remember("m", Summary { user_id: 1, count: 3, hash: hashes[3], text: "three".into() });
        assert_eq!(c.find("m", 1, &hashes), Some((3, "three".into())));
        assert_eq!(c.find("m", 2, &hashes), None);
        let mut edited = talk.clone();
        edited[2] = message("user", "edited");
        assert_eq!(c.find("m", 1, &prefix_hashes(&edited)), Some((1, "one".into())));
        c.forget("m");
        assert_eq!(c.find("m", 1, &hashes), None);
    }

    #[test]
    fn estimate_learns_from_real_token_counts() {
        let c = Compactor::default();
        c.learn("m", 1000.0, 1500);
        assert_eq!(c.scale("m"), Some(1.5));
        c.learn("m", 10.0, 500);
        assert_eq!(c.scale("m"), Some(1.5));
        let image = serde_json::from_value::<ChatMessage>(json!({"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}]})).unwrap();
        assert!(message_tokens(&image) > 1000.0);
        assert!(text_tokens("中文字") > text_tokens("abc"));
    }

    #[test]
    fn percent_limits() {
        assert!(validate_percent(None).is_ok() && validate_percent(Some(80)).is_ok());
        assert!(validate_percent(Some(0)).is_err() && validate_percent(Some(100)).is_err());
    }
}
