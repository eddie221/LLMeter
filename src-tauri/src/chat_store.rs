//! The JSON files of chats, one per chat with all of its messages. Clients only ever hold part of
//! a chat: `list` leaves the messages out, `load` returns some, and `save` changes what it was sent.

use crate::types::{ChatMessagePage, ChatMessageRecord, ChatSessionChange, ChatSessionRecord, ChatSessionSummary};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

/// `save` reads the file before it writes it, and the web server handles requests at once.
static SAVING: Mutex<()> = Mutex::new(());

/// Tokens as the Chat page estimates them: 4 characters each, counted as JavaScript does.
fn estimate(message: &ChatMessageRecord, attached: u64) -> u64 {
    (message.content.encode_utf16().count() as u64 + attached).div_ceil(4)
}

/// What a message's attachments add to the estimate: text by its size, others by their name.
fn attached_length(message: &ChatMessageRecord) -> u64 {
    message.attachments.as_ref().and_then(|value| value.as_array()).into_iter().flatten()
        .map(|file| match file["kind"].as_str() {
            Some("text") => file["size"].as_u64().unwrap_or(0),
            _ => file["name"].as_str().map_or(0, |name| name.encode_utf16().count() as u64),
        })
        .sum()
}

fn read(path: &Path) -> Result<ChatSessionRecord, String> {
    let json = std::fs::read_to_string(path).map_err(|err| format!("Could not read the chat: {err}"))?;
    serde_json::from_str(&json).map_err(|err| format!("Could not read the chat: {err}"))
}

/// The chats in a folder without their messages, last changed first.
pub fn list(dir: &Path) -> Result<Vec<ChatSessionSummary>, String> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut sessions = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|err| err.to_string())? {
        let path = entry.map_err(|err| err.to_string())?.path();
        if !path.is_file() || path.extension() != Some("json".as_ref()) || path.file_name() == Some("group.json".as_ref()) {
            continue;
        }
        if let Ok(ChatSessionRecord { meta, messages }) = read(&path) {
            sessions.push(ChatSessionSummary {
                meta,
                token_estimate: messages.iter().map(|message| estimate(message, attached_length(message))).sum(),
            });
        }
    }
    sessions.sort_by(|a, b| b.meta.updated_at.cmp(&a.meta.updated_at));
    Ok(sessions)
}

/// The last `limit` messages before the message with index `before`; without them, all messages.
pub fn load(path: &Path, before: Option<usize>, limit: Option<usize>) -> Result<ChatMessagePage, String> {
    let mut messages = read(path)?.messages;
    messages.truncate(before.unwrap_or(usize::MAX));
    let start = messages.len().saturating_sub(limit.unwrap_or(usize::MAX));
    let page = messages.split_off(start);
    Ok(ChatMessagePage {
        messages: page,
        message_start: start,
        earlier_tokens: messages.iter().map(|message| estimate(message, 0)).sum(),
    })
}

/// Saves a chat. The stored messages before `message_start` stay; without `messages`, all do.
pub fn save(path: &Path, change: ChatSessionChange) -> Result<(), String> {
    let _saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    let messages = match change.messages {
        Some(messages) if change.message_start == 0 => messages,
        sent => {
            let mut stored = read(path)?.messages;
            if let Some(sent) = sent {
                if stored.len() < change.message_start {
                    return Err("This chat was changed somewhere else. Open it again.".into());
                }
                stored.truncate(change.message_start);
                stored.extend(sent);
            }
            stored
        }
    };
    write(path, &ChatSessionRecord { meta: change.meta, messages })
}

/// Adds a reply at the end of a chat, whatever changed in it while the model was answering.
/// A chat that was deleted meanwhile stays deleted.
pub fn append(path: &Path, message: ChatMessageRecord, updated_at: i64) -> Result<(), String> {
    let _saving = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    if !path.exists() {
        return Ok(());
    }
    let mut chat = read(path)?;
    chat.messages.push(message);
    chat.meta.updated_at = updated_at;
    write(path, &chat)
}

fn write(path: &Path, chat: &ChatSessionRecord) -> Result<(), String> {
    let json = serde_json::to_string_pretty(chat).map_err(|err| err.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    // Renamed when complete, so nobody reads a half-written chat.
    let part = path.with_extension("part");
    std::fs::write(&part, json).and_then(|()| std::fs::rename(&part, path)).map_err(|err| {
        let _ = std::fs::remove_file(&part);
        format!("Could not save the chat: {err}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn change(value: serde_json::Value) -> ChatSessionChange {
        let mut session = json!({ "id": "c", "title": "t", "model": "m", "systemPrompt": "", "createdAt": 1, "updatedAt": 2 });
        session.as_object_mut().unwrap().extend(value.as_object().unwrap().clone());
        serde_json::from_value(session).unwrap()
    }

    fn message(content: &str) -> serde_json::Value {
        json!({ "role": "user", "content": content, "timestamp": 1 })
    }

    fn contents(page: &ChatMessagePage) -> Vec<&str> {
        page.messages.iter().map(|message| message.content.as_str()).collect()
    }

    #[test]
    fn a_client_with_part_of_a_chat_never_loses_the_rest() {
        let dir = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-chat-store"));
        let path = dir.join("c.json");
        let all: Vec<_> = (0..25).map(|i| message(&format!("m{i:02}"))).collect();
        save(&path, change(json!({ "messages": all }))).unwrap();

        let last = load(&path, None, Some(10)).unwrap();
        assert_eq!((last.message_start, last.earlier_tokens, contents(&last)[0]), (15, 15, "m15"));
        let earlier = load(&path, Some(5), Some(10)).unwrap();
        assert_eq!((earlier.message_start, contents(&earlier)), (0, vec!["m00", "m01", "m02", "m03", "m04"]));
        assert_eq!(load(&path, Some(15), None).unwrap().messages.len(), 15);

        // A new title keeps every message.
        save(&path, change(json!({ "title": "new" }))).unwrap();
        let listed = list(&dir).unwrap();
        assert_eq!((listed.len(), listed[0].meta.title.as_str(), listed[0].token_estimate), (1, "new", 25));
        assert!(serde_json::to_value(&listed[0]).unwrap().get("messages").is_none());

        // The loaded part replaces only itself.
        save(&path, change(json!({ "messages": [message("last")], "messageStart": 24 }))).unwrap();
        let all = load(&path, None, None).unwrap();
        assert_eq!((all.messages.len(), contents(&all)[23], contents(&all)[24]), (25, "m23", "last"));

        // A reply goes to the end and keeps what changed meanwhile.
        append(&path, serde_json::from_value(message("reply")).unwrap(), 9).unwrap();
        let chat = read(&path).unwrap();
        assert_eq!((chat.messages.len(), chat.messages[25].content.as_str(), chat.meta.title.as_str(), chat.meta.updated_at), (26, "reply", "t", 9));
        append(&dir.join("deleted.json"), serde_json::from_value(message("reply")).unwrap(), 9).unwrap();
        assert!(!dir.join("deleted.json").exists());

        // Nothing is written when the earlier messages are not there.
        assert!(save(&path, change(json!({ "messages": [], "messageStart": 27 }))).is_err());
        std::fs::write(&path, "{").unwrap();
        assert!(save(&path, change(json!({}))).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn token_estimate_counts_attachments_like_the_chat_page() {
        let message = |value| serde_json::from_value::<ChatMessageRecord>(value).unwrap();
        let sent = message(json!({ "role": "user", "content": "中文😀", "attachments": [
            { "name": "a.txt", "kind": "text", "size": 40 }, { "name": "b.png", "kind": "image", "size": 9000 }] }));
        assert_eq!(estimate(&sent, attached_length(&sent)), (4u64 + 40 + 5).div_ceil(4));
    }
}
