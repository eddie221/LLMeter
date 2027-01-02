//! The in-app chat flow shared by the desktop app (Tauri command) and the web UI
//! (`/web/chat`): build the request, stream it, support stopping, and write the request log.

use crate::auth::{now_ts, token_estimate};
use crate::db::Db;
use crate::inference::{run_chat_with, ChatCompletionRequest, ChatMessage, PartialReply};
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
        // Without one, the model's load settings decide, as for API clients.
        max_tokens: params.as_ref().and_then(|p| p.max_tokens),
        top_p: params.as_ref().and_then(|p| p.top_p),
        top_k: params.as_ref().and_then(|p| p.top_k),
        min_p: params.as_ref().and_then(|p| p.min_p),
        repeat_penalty: params.as_ref().and_then(|p| p.repeat_penalty),
        presence_penalty: params.as_ref().and_then(|p| p.presence_penalty),
        stop: params.as_ref().and_then(|p| p.stop.clone()),
        reasoning_effort: params.as_ref().and_then(|p| p.reasoning_effort.clone()),
        tools: None,
        tool_choice: None,
        parallel_tool_calls: None,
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
    // The reply so far, kept outside the request future so a stop can still return it.
    let partial = std::sync::Mutex::new(PartialReply::default());
    let on_chunk = |chunk: &serde_json::Value| partial.lock().unwrap().push(chunk);
    // Dropping the in-flight future closes the connection, which stops generation.
    let outcome = match &cancel {
        Some(notify) => tokio::select! {
            res = run_chat_with(db, runtime, request, &owner, Some(on_delta), Some(&on_chunk), true) => Some(res),
            _ = notify.notified() => None,
        },
        None => Some(run_chat_with(db, runtime, request, &owner, Some(on_delta), Some(&on_chunk), true).await),
    };
    if let Some(id) = &request_id {
        runtime.finish_chat(id);
    }
    let Some(outcome) = outcome else {
        let partial = partial.into_inner().unwrap();
        let (log_output, output_tokens) = (partial.log_output(), partial.output_tokens());
        let text = partial.text;
        runtime
            .push_log(format!("< stopped by user  model=\"{}\"  partial_chars={}", model, text.chars().count()))
            .await;
        // Stopped before the model produced anything, e.g. while still queued.
        if output_tokens == 0 {
            return Err("Generation stopped.".into());
        }
        let input_tokens = token_estimate(&input_text);
        log(log_output, input_tokens, output_tokens, 200, None, (None, None));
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
    log(result.log_output(), result.input_tokens, result.output_tokens, 200, None, (result.cached_tokens, result.tokens_per_second));
    tracing::info!(output_tokens = result.output_tokens, time_ms = result.time_ms, "chat completed");
    Ok(serde_json::json!({
        "text": result.output_text,
        "output_tokens": result.output_tokens,
        "input_tokens": result.input_tokens,
        "time_ms": result.time_ms,
        "cached_tokens": result.cached_tokens,
        "tokens_per_second": result.tokens_per_second,
        "finish_reason": finish_reason,
        "compacted": result.compacted,
        "continued": result.continued,
        "cut_off": result.cut_off,
        // The token limit can end a reply before the answer starts; the thinking is all there is.
        "thinking": result.output_text.trim().is_empty().then_some(result.thinking),
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::types::ModelLoadSettings;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    /// Writes a summary when asked without `stream`; else uses up the `max_tokens` it was sent:
    /// for an answer when asked to write, which it finishes when asked to continue, or thinking.
    const THINKING_MODEL: &str = r#"#!/usr/bin/env python3
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if self.path == '/health' else 404)
        self.end_headers()
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        base = {'id':'t','object':'chat.completion','created':0,'model':'m'}
        if body.get('stream'):
            last, limit = body['messages'][-1]['content'], body.get('max_tokens')
            done = last.startswith('Your answer was interrupted')
            delta = {'content':' and the rest'} if done else {'content':'The start'} if last.endswith('write') else {'reasoning_content':'limit %s' % limit}
            chunk = {**base, 'choices':[{'index':0,'delta':delta,'finish_reason':'stop' if done else 'length'}],
                     'usage':{'prompt_tokens':0,'completion_tokens':limit,'total_tokens':limit}}
            reply = 'data: ' + json.dumps(chunk) + '\n\ndata: [DONE]\n\n'
        else:
            reply = json.dumps({**base, 'choices':[{'index':0,'message':{'role':'assistant','content':'SUMMARY'},'finish_reason':'stop'}]})
        self.send_response(200)
        self.end_headers()
        self.wfile.write(reply.encode())
if '--port' in sys.argv:
    ThreadingHTTPServer(('127.0.0.1', int(sys.argv[sys.argv.index('--port')+1])), Handler).serve_forever()
"#;

    #[tokio::test]
    async fn a_reply_reports_thinking_cut_off_at_the_limit_and_compacting() {
        let root = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-chat-test"));
        std::fs::create_dir_all(&root).unwrap();
        let program = root.join("llama-server");
        std::fs::write(&program, THINKING_MODEL).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(root.join("m.gguf"), "test weights").unwrap();
        let db = Db::new(root.join("test.sqlite"), root.join("store"));
        db.init().unwrap();
        let settings = json!({ "host": "127.0.0.1", "port": 1, "allow_non_localhost": false, "require_api_key": true, "llama_cpp_path": program });
        db.save_settings(serde_json::from_value(settings).unwrap()).unwrap();
        let model = db.import_model(root.join("m.gguf").to_string_lossy().into()).unwrap();
        let runtime = ModelRuntime::new();
        let load: ModelLoadSettings = serde_json::from_value(json!({
            "temperature": 0.7, "limit_response_length": false, "max_tokens": null, "context_overflow": "", "stop_strings": [], "top_k": null,
            "repeat_penalty_enabled": false, "repeat_penalty": null, "presence_penalty_enabled": false, "presence_penalty": null,
            "top_p_enabled": false, "top_p": null, "min_p_enabled": false, "min_p": null, "compact_percent": 50
        })).unwrap();
        runtime.load_model(&db, model.id, Some(4096), None, Some(load)).await.unwrap();
        let chat = |messages: serde_json::Value, max_tokens: Option<u32>| {
            let messages = serde_json::from_value(messages).unwrap();
            let params = Some(serde_json::from_value(json!({ "max_tokens": max_tokens })).unwrap());
            let request = AppChatRequest { user_id: 1, model: model.name.clone(), messages, params, request_id: None, source: "web" };
            run_app_chat(&db, &runtime, request, &|_| {})
        };

        // The user's own limit ends the reply; nothing is compacted for it.
        let limited = chat(json!([{ "role": "user", "content": "hi" }]), Some(50)).await.unwrap();
        assert_eq!((limited["text"].as_str(), limited["thinking"].as_str(), limited["finish_reason"].as_str()), (Some(""), Some("limit 50"), Some("length")));
        assert_eq!((&limited["compacted"], &limited["continued"]), (&json!(0), &json!(0)));
        assert!(limited["cut_off"].as_str().unwrap().contains("Max Tokens (50)"));

        // Filling the context: compacted, and the answer goes on where it stopped.
        let written = chat(json!([{ "role": "user", "content": "write" }]), None).await.unwrap();
        assert_eq!((&written["text"], &written["continued"], &written["cut_off"]), (&json!("The start and the rest"), &json!(1), &json!(null)));

        // A model that never stops thinking is stopped.
        let endless = chat(json!([{ "role": "user", "content": "hi" }]), None).await.unwrap();
        assert_eq!(endless["continued"], crate::compact::MAX_CONTINUES);
        assert!(endless["cut_off"].as_str().unwrap().contains("again after compacting"));
        let limits: Vec<u32> = endless["thinking"].as_str().unwrap().split("\n\n").map(|t| t[6..].parse().unwrap()).collect();
        assert!(limits.len() == 2 && limits.iter().all(|n| (2000..4096).contains(n)), "{limits:?}");

        // So is one whose question leaves no room.
        let huge = chat(json!([{ "role": "user", "content": "word ".repeat(2500) }]), None).await.unwrap();
        assert!(huge["cut_off"].as_str().unwrap().contains("could not be compacted"));

        let long = "word ".repeat(1000);
        let talk = json!([{ "role": "user", "content": long }, { "role": "assistant", "content": long }, { "role": "user", "content": "write" }]);
        assert_eq!(chat(talk.clone(), None).await.unwrap()["compacted"], 2);
        // The next request reuses the summary, so there is nothing new to tell.
        assert_eq!(chat(talk, None).await.unwrap()["compacted"], 0);
        runtime.shutdown_all().await;
        std::fs::remove_dir_all(root).unwrap();
    }
}
