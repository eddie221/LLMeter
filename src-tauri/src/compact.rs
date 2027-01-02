//! Compacting long conversations before they reach a local model.
//!
//! When a request is estimated to fill `compact_percent` of the model's context window, the
//! model itself summarizes the conversation, and the older messages are replaced by that
//! summary; the most recent ones stay as they are. API clients send the whole history every
//! time, so summaries are remembered (in memory, per user, until the model is ejected) by the
//! messages they replace and used again for later requests of the same conversation.
//! Works the same for llama-server and oMLX because it only changes the request.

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
/// Used when whoever loads a model says nothing about compacting.
pub const DEFAULT_PERCENT: u32 = 80;
const MAX_SUMMARIES: usize = 32;
/// Until a model has answered once, assume the estimate is a little low.
const DEFAULT_RATES: Rates = Rates { scale: 1.1, image: 1000.0 };

const INSTRUCTION: &str = "The conversation is about to exceed the context window, so its older part will be replaced by your summary. \
Write that summary now, in the language of the conversation. Keep everything needed to continue: the user's goals and explicit instructions, \
decisions made and why, facts, names, numbers, file paths, code and commands that still matter, results of tool calls, what is done, and what is still open. \
If the last message is unfinished work of yours, keep its findings and how far it got. \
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
    /// Max Tokens of the load settings, when Limit Response Length is on.
    pub max_tokens: Option<u32>,
}

impl ContextPolicy {
    /// Prompt tokens at which older messages are compacted: the chosen percent, or earlier when
    /// `reserve` tokens would not be left for the reply. Never below half of the window, so that a
    /// small one still holds a conversation.
    fn threshold(&self, reserve: u32) -> Option<f64> {
        let window = self.window as f64;
        self.percent.map(|p| (window * p as f64 / 100.0).min(window - (reserve as f64).min(window / 2.0)))
    }

    fn summary_tokens(&self) -> u32 {
        (self.window / 8).clamp(256, 4096)
    }

    /// Longest request for a summary that still leaves room to write it.
    fn summary_room(&self) -> f64 {
        self.window.saturating_sub(self.summary_tokens()) as f64 * 0.95
    }
}

/// Room kept for a chat reply, thinking included, when Limit Response Length is off.
pub const REPLY_RESERVE: u32 = 8192;
/// How often one chat reply may be compacted while it is written, so that it always ends.
pub const MAX_CONTINUES: u32 = 1;
const CONTINUE: &str = "Your answer was interrupted. Continue it exactly where it stopped. Do not repeat anything and do not comment on the interruption.";
const RESUME: &str = "You had already started on the last request: go on from the progress above instead of starting over.";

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

/// What a request holds: its unscaled text tokens and its images.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Estimate {
    text: f64,
    images: usize,
}

impl std::iter::Sum for Estimate {
    fn sum<I: Iterator<Item = Self>>(parts: I) -> Self {
        parts.fold(Self::default(), |a, b| Self { text: a.text + b.text, images: a.images + b.images })
    }
}

/// Real prompt tokens per estimated text token and per image, learned from answered requests.
/// Separate, because an image takes from a hundred to thousands of tokens.
#[derive(Debug, Clone, Copy)]
struct Rates {
    scale: f64,
    image: f64,
}

impl Default for Rates {
    fn default() -> Self {
        DEFAULT_RATES
    }
}

impl Rates {
    fn tokens(&self, estimate: Estimate) -> f64 {
        estimate.text * self.scale + estimate.images as f64 * self.image
    }
}

#[derive(Default)]
struct ModelState {
    rates: Rates,
    summaries: VecDeque<Summary>,
}

/// Summaries and token rates of the loaded models, by runtime name.
#[derive(Clone, Default)]
pub struct Compactor {
    models: Arc<Mutex<HashMap<String, ModelState>>>,
}

impl Compactor {
    pub fn forget(&self, model: &str) {
        self.models.lock().unwrap().remove(model);
    }

    fn rates(&self, model: &str) -> Rates {
        self.models.lock().unwrap().get(model).map_or(DEFAULT_RATES, |m| m.rates)
    }

    /// Learn from an answered request how many real tokens the estimate stands for.
    pub fn learn(&self, model: &str, estimate: Estimate, prompt_tokens: i64) {
        if prompt_tokens <= 0 {
            return;
        }
        let real = prompt_tokens as f64;
        let mut models = self.models.lock().unwrap();
        let rates = &mut models.entry(model.to_string()).or_default().rates;
        if estimate.images > 0 {
            rates.image = ((real - estimate.text * rates.scale) / estimate.images as f64).clamp(50.0, 10_000.0);
        } else if estimate.text >= 200.0 {
            // Short prompts are mostly chat template and would skew it.
            rates.scale = (real / estimate.text).clamp(0.25, 4.0);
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

fn message_estimate(message: &ChatMessage) -> Estimate {
    let images = match &message.content {
        ChatMessageContent::Parts(parts) => parts.iter().filter(|p| p.kind == "image_url").count(),
        _ => 0,
    };
    let calls = message.tool_calls.as_ref().map_or(0.0, |c| text_tokens(&serde_json::to_string(c).unwrap_or_default()));
    Estimate { text: 4.0 + text_tokens(&message.content.to_log_text()) + calls, images }
}

/// Estimate of a whole request, tools included.
pub fn estimate(request: &ChatCompletionRequest) -> Estimate {
    let tools = request.tools.as_ref().map_or(0.0, |t| text_tokens(&serde_json::to_string(t).unwrap_or_default()));
    request.messages.iter().map(message_estimate).chain([Estimate { text: tools, images: 0 }]).sum()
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

/// Where the kept messages start: as many of the last ones as fit in `budget`
/// tokens, at least one, and never a tool result apart from the call it answers.
/// 0 means there is nothing older to compact.
fn split_point(messages: &[ChatMessage], budget: f64, rates: Rates) -> usize {
    let mut start = messages.len();
    let mut used = 0.0;
    while start > 0 {
        used += rates.tokens(message_estimate(&messages[start - 1]));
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
/// makes a summary. A failed summary does not fail the request; the engine itself refuses
/// prompts that do not fit. `reserve` is the room to keep for the reply. Also returns how many messages were summarized just now.
pub async fn fit_request(
    db: &Db,
    runtime: &ModelRuntime,
    endpoint: &str,
    mut request: ChatCompletionRequest,
    policy: ContextPolicy,
    reserve: u32,
    owner: &TaskOwner,
) -> Result<(ChatCompletionRequest, usize), String> {
    let model = request.model.clone();
    let mut compacted = 0;
    let compactor = &runtime.compactor;
    let rates = compactor.rates(&model);
    if let Some(threshold) = policy.threshold(reserve) {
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
        let before = rates.tokens(estimate(&request));
        if before >= threshold {
            // Keep about a quarter of the window, less when compacting starts early.
            let keep = (policy.window as f64 * 0.25).min(threshold / 2.0);
            let cut = covered + split_point(&talk[covered..], keep, rates);
            if cut > covered {
                runtime.push_log(format!("[{model}] Compacting: about {before:.0} of {} context tokens in use", policy.window)).await;
                match summarize(db, runtime, endpoint, &request, system, known.as_ref().map(|(_, t)| t.as_str()), &talk[covered..cut], policy, rates, owner).await {
                    Ok(text) => {
                        request.messages = with_summary(system, &text, &talk[cut..]);
                        compacted = cut - covered;
                        compactor.remember(&model, Summary { user_id: owner.user_id, count: cut, hash: hashes[cut], text });
                        runtime.push_log(format!("[{model}] Compacted {cut} earlier messages; now about {:.0} tokens", rates.tokens(estimate(&request)))).await;
                    }
                    Err(err) => runtime.push_log(format!("[{model}] Compacting failed, sending the conversation as it is: {err}")).await,
                }
            }
        }
    }
    Ok((request, compacted))
}

/// Tokens the model may write for this request before the context window is full, or, when the
/// reply can be compacted, before there is no room left to summarize it.
pub fn room_to_write(runtime: &ModelRuntime, request: &ChatCompletionRequest, policy: ContextPolicy, compacting: bool) -> u32 {
    let prompt = runtime.compactor.rates(&request.model).tokens(estimate(request));
    // 200: the request for the summary itself.
    let end = if compacting { policy.summary_room() - 200.0 } else { policy.window as f64 };
    (end - prompt).max(64.0) as u32
}

/// The last part of `text`, at most `budget` tokens.
fn tail(text: &str, budget: f64, rates: Rates) -> &str {
    let mut used = 0.0;
    let start = text.char_indices().rev().take_while(|(_, c)| {
        used += rates.scale * if c.is_ascii() { 0.25 } else { 0.8 };
        used <= budget
    });
    &text[start.last().map_or(text.len(), |(at, _)| at)..]
}

/// A reply that filled the context while it was written: the request that goes on with it.
/// The conversation, `thinking` and `written` become a summary; `question` stays, and so does the
/// end of the answer.
#[allow(clippy::too_many_arguments)]
pub async fn continue_request(
    db: &Db,
    runtime: &ModelRuntime,
    endpoint: &str,
    request: &ChatCompletionRequest,
    question: &ChatMessage,
    thinking: &str,
    written: &str,
    policy: ContextPolicy,
    owner: &TaskOwner,
) -> Result<ChatCompletionRequest, String> {
    let model = &request.model;
    let rates = runtime.compactor.rates(model);
    let head = request.messages.iter().take_while(|m| m.role == "system").count();
    let mut current = request.clone();
    let progress = [("My thinking so far", thinking), ("My answer so far", written)]
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(title, text)| format!("[{title}, not finished]\n{text}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    current.messages.push(ChatMessage::new("assistant", ChatMessageContent::text(progress)));
    let (system, talk) = current.messages.split_at(head);
    runtime.push_log(format!("[{model}] Context full while answering: compacting")).await;
    let summary = summarize(db, runtime, endpoint, &current, system, None, talk, policy, rates, owner).await?;
    let mut next = request.clone();
    next.messages = with_summary(system, &format!("{summary}\n\n{RESUME}"), std::slice::from_ref(question));
    if !written.trim().is_empty() {
        next.messages.push(ChatMessage::new("assistant", ChatMessageContent::text(tail(written, policy.window as f64 / 8.0, rates))));
        next.messages.push(ChatMessage::new("user", ChatMessageContent::text(CONTINUE)));
    }
    let size = rates.tokens(estimate(&next));
    if size + policy.window as f64 / 4.0 > policy.summary_room() {
        return Err("the system prompt, the question and the summary alone almost fill the context".into());
    }
    runtime.push_log(format!("[{model}] Compacted the reply so far; now about {size:.0} tokens")).await;
    Ok(next)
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
    rates: Rates,
    owner: &TaskOwner,
) -> Result<String, String> {
    let max_tokens = policy.summary_tokens();
    let room = policy.summary_room();
    let mut ask = current.clone();
    ask.max_tokens = Some(max_tokens);
    ask.stop = None;
    ask.temperature = Some(0.2);
    ask.reasoning_effort = Some("none".into());
    ask.tool_choice = None;
    // The whole conversation as it is, tools too, continues what the engine has in its KV
    // cache, so only the new messages and the instruction have to be read.
    ask.messages = summary_messages(current.messages.clone());
    if rates.tokens(estimate(&ask)) <= room {
        match ask_model(db, runtime, endpoint, &ask, older.len(), owner).await {
            Ok(text) => return Ok(text),
            Err(err) => runtime.push_log(format!("[{}] Summary attempt failed ({err}); trying with the older messages only", ask.model)).await,
        }
    }
    // Too long for that, or the model answered with a tool call: only the older messages,
    // without tools, leaving out the oldest ones when even those do not fit.
    ask.tools = None;
    ask.parallel_tool_calls = None;
    let mut from = 0;
    loop {
        let part = &older[from..];
        ask.messages = summary_messages(match previous {
            Some(text) => with_summary(system, text, part),
            None => system.iter().chain(part).cloned().collect(),
        });
        if rates.tokens(estimate(&ask)) <= room {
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

    const ONE: Rates = Rates { scale: 1.0, image: 1000.0 };

    fn message(role: &str, text: &str) -> ChatMessage {
        ChatMessage::new(role, ChatMessageContent::text(text))
    }

    #[test]
    fn split_keeps_tool_results_with_their_call() {
        let long = "x".repeat(400);
        let talk = [message("user", &long), message("assistant", &long), message("tool", &long), message("tool", &long), message("assistant", "ok"), message("user", "next")];
        // The budget would start at a tool result: move on to the next turn.
        assert_eq!(split_point(&talk, 220.0, ONE), 4);
        assert_eq!(split_point(&talk, 1.0, ONE), 5);
        assert_eq!(split_point(&talk, 1e9, ONE), 0);
        // Ending in tool results: go back to the call.
        assert_eq!(split_point(&talk[..4], 1.0, ONE), 1);
        assert_eq!(split_point(&talk[..1], 1.0, ONE), 0);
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
        c.learn("m", Estimate { text: 1000.0, images: 0 }, 1500);
        assert_eq!(c.rates("m").scale, 1.5);
        c.learn("m", Estimate { text: 10.0, images: 0 }, 500);
        assert_eq!(c.rates("m").scale, 1.5);
        let image = serde_json::from_value::<ChatMessage>(json!({"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}]})).unwrap();
        assert!(ONE.tokens(message_estimate(&image)) > 1000.0);
        assert!(text_tokens("中文字") > text_tokens("abc"));
    }

    #[test]
    fn tail_keeps_the_end_within_the_budget() {
        assert_eq!(tail("abcdefgh", 1.0, ONE), "efgh");
        assert_eq!(tail("前面後面", 1.7, ONE), "後面");
        assert_eq!((tail("abc", 100.0, ONE), tail("abc", 0.0, ONE)), ("abc", ""));
    }

    #[test]
    fn the_reply_gets_its_room() {
        let at = |window, percent, reserve| ContextPolicy { window, percent, max_tokens: None }.threshold(reserve);
        assert_eq!(at(10_000, Some(80), 0), Some(8_000.0));
        assert_eq!(at(10_000, Some(80), 3_000), Some(7_000.0));
        assert_eq!(at(4_096, Some(80), REPLY_RESERVE), Some(2_048.0));
        assert_eq!(at(131_072, Some(50), REPLY_RESERVE), Some(65_536.0));
        assert_eq!(at(4_096, None, REPLY_RESERVE), None);
    }

    #[test]
    fn percent_limits() {
        assert!(validate_percent(None).is_ok() && validate_percent(Some(80)).is_ok());
        // Left out of the load settings: on. Null: off.
        let mut settings = json!({ "temperature": 0.7, "limit_response_length": false, "max_tokens": null, "context_overflow": "", "stop_strings": [], "top_k": null,
            "repeat_penalty_enabled": false, "repeat_penalty": null, "presence_penalty_enabled": false, "presence_penalty": null,
            "top_p_enabled": false, "top_p": null, "min_p_enabled": false, "min_p": null });
        let percent = |v: &serde_json::Value| serde_json::from_value::<crate::types::ModelLoadSettings>(v.clone()).unwrap().compact_percent;
        assert_eq!(percent(&settings), Some(DEFAULT_PERCENT));
        settings["compact_percent"] = json!(null);
        assert_eq!(percent(&settings), None);
        assert!(validate_percent(Some(0)).is_err() && validate_percent(Some(100)).is_err());
    }

    #[test]
    fn images_do_not_skew_the_estimate_of_text() {
        let c = Compactor::default();
        c.learn("m", Estimate { text: 1000.0, images: 0 }, 900);
        // A small picture: 250 tokens, not the 1000 assumed before.
        c.learn("m", Estimate { text: 100.0, images: 1 }, 340);
        assert_eq!(c.rates("m").tokens(Estimate { text: 1000.0, images: 2 }).round(), 1400.0);
    }
}
