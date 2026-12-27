//! Usage limits per user and per API key: requests a minute, tokens a day, tokens a month.
//! Admins set them in Users & keys; `admit` applies them before a request joins the queue.

use crate::db::Db;
use crate::model_runtime::{ModelRuntime, TaskOwner};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Start of the error when a limit is reached. The API answers it with 429.
pub const LIMIT_ERROR: &str = "Usage limit reached";
const MINUTE: Duration = Duration::from_secs(60);

/// When each limited user and key made its requests of the last minute, by (scope, id).
#[derive(Default)]
pub struct RecentRequests(Mutex<HashMap<(String, i64), VecDeque<Instant>>>);

/// Fails when the user or the API key of a request has used up one of its limits.
// shortcut: tokens are counted when a request ends, so requests already running can pass a
// token limit; reserve tokens at the start if limits must be exact.
pub fn admit(db: &Db, runtime: &ModelRuntime, owner: &TaskOwner) -> Result<(), String> {
    let limits = db.usage_limits(Some(owner))?;
    let who = |scope: &str| if scope == "key" { "API key" } else { "user" };
    for limit in &limits {
        for (max, used, period, reset) in [
            (limit.tokens_per_day, limit.tokens_today, "day", "at midnight"),
            (limit.tokens_per_month, limit.tokens_this_month, "month", "on the 1st of next month"),
        ] {
            if let Some(max) = max.filter(|max| used >= *max) {
                return Err(format!("{LIMIT_ERROR}: this {} may use {max} tokens a {period} and has used {used}. It resets {reset}.", who(&limit.scope)));
            }
        }
    }
    let mut recent = runtime.recent_requests.0.lock().unwrap();
    let now = Instant::now();
    let rated: Vec<_> = limits.iter().filter_map(|l| Some(((l.scope.clone(), l.target_id), l.requests_per_minute?))).collect();
    for (key, max) in &rated {
        let times = recent.entry(key.clone()).or_default();
        while times.front().is_some_and(|t| now.duration_since(*t) >= MINUTE) {
            times.pop_front();
        }
        if times.len() as i64 >= *max {
            let wait = times.front().map_or(MINUTE, |t| MINUTE - now.duration_since(*t)).as_secs() + 1;
            return Err(format!("{LIMIT_ERROR}: this {} may send {max} requests a minute. Try again in {wait}s.", who(&key.0)));
        }
    }
    for (key, _) in rated {
        recent.entry(key).or_default().push_back(now);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{generate_secret, now_ts};
    use crate::types::*;

    #[test]
    fn limits_stop_a_user_or_a_key_and_nobody_else() {
        let dir = std::env::temp_dir().join(generate_secret("llmeter-limits-test"));
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let user = |name: &str| db.create_user(CreateUserRequest { username: name.into(), display_name: name.into(), password: "Str0ng!Passw0rd".into(), role: "user".into() }).unwrap().id;
        let (ann, bob) = (user("ann"), user("bob"));
        let key = db.create_api_key(ann, "a".into()).unwrap().record;
        let other = db.create_api_key(ann, "b".into()).unwrap().record;
        let set = |scope: &str, target_id, rpm, day, month| db.set_usage_limit(SetUsageLimitRequest { scope: scope.into(), target_id, requests_per_minute: rpm, tokens_per_day: day, tokens_per_month: month });
        let log = |prefix: &str, tokens, status_code, created_at| db.add_log(&RequestLogRecord {
            id: 0, user_id: ann, username: None, display_name: None, api_key_prefix: prefix.into(), endpoint: "/v1/messages".into(),
            model: None, input_text: String::new(), output_text: String::new(), input_tokens: tokens, output_tokens: 1,
            status_code, error_message: None, created_at, cached_tokens: None, tokens_per_second: None,
        }).unwrap();
        let runtime = ModelRuntime::new();
        let ask = |user_id, source: &str| admit(&db, &runtime, &TaskOwner::new(user_id, source, "/v1/messages"));

        // Failed requests and earlier months do not count.
        log(&key.key_prefix, 5_000, 400, now_ts());
        log(&key.key_prefix, 5_000, 200, now_ts() - 40 * 86_400);
        set("key", key.id, None, Some(100), None).unwrap();
        ask(ann, &key.key_prefix).unwrap();
        log(&key.key_prefix, 99, 200, now_ts());
        assert!(ask(ann, &key.key_prefix).unwrap_err().starts_with(LIMIT_ERROR));
        ask(ann, &other.key_prefix).unwrap();

        // A user's limit covers all their keys and the app; it leaves others alone.
        set("user", ann, None, None, Some(100)).unwrap();
        assert!(ask(ann, &other.key_prefix).unwrap_err().contains("a month"));
        assert!(ask(ann, "web").is_err());
        ask(bob, "web").unwrap();
        let listed = db.usage_limits(None).unwrap();
        assert_eq!(listed.iter().map(|l| (l.scope.as_str(), l.target_id, l.tokens_today)).collect::<Vec<_>>(), [("key", key.id, 100), ("user", ann, 100)]);

        // Requests a minute; clearing every field removes the limit.
        set("user", bob, Some(2), None, None).unwrap();
        ask(bob, "web").unwrap();
        ask(bob, "desktop").unwrap();
        assert!(ask(bob, "web").unwrap_err().contains("requests a minute"));
        set("user", bob, None, None, None).unwrap();
        ask(bob, "web").unwrap();
        assert!(set("user", bob, Some(0), None, None).is_err());
        assert!(set("team", bob, Some(1), None, None).is_err());

        db.delete_api_key(key.id).unwrap();
        db.delete_user(ann).unwrap();
        assert!(db.usage_limits(None).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
