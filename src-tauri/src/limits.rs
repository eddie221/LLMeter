//! Usage limits per user and per API key: requests a minute, and tokens and cost a day and a month.
//! Admins set those of every user and of anonymous requests in Settings, and those of one user or
//! key in Users & keys; `admit` applies them before a request joins the queue.

use crate::db::Db;
use crate::model_runtime::{ModelRuntime, TaskOwner};
use crate::types::ANONYMOUS_USER;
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
// shortcut: tokens and cost are counted when a request ends, so requests already running can pass
// a limit; reserve them at the start if limits must be exact.
pub fn admit(db: &Db, runtime: &ModelRuntime, owner: &TaskOwner) -> Result<(), String> {
    let limits = db.usage_limits(Some(owner))?;
    let who = |scope: &str, id: i64| match (scope, id) {
        ("key", _) => "this API key",
        (_, ANONYMOUS_USER) => "anonymous access",
        _ => "this user",
    };
    for limit in &limits {
        let (who, values) = (who(&limit.scope, limit.target_id), &limit.values);
        for (max_tokens, tokens, max_cost, cost, period, reset) in [
            (values.tokens_per_day, limit.tokens_today, values.cost_per_day, limit.cost_today, "day", "at midnight"),
            (values.tokens_per_month, limit.tokens_this_month, values.cost_per_month, limit.cost_this_month, "month", "on the 1st of next month"),
        ] {
            if let Some(max) = max_tokens.filter(|max| tokens >= *max) {
                return Err(format!("{LIMIT_ERROR}: {who} may use {max} tokens a {period} and has used {tokens}. It resets {reset}."));
            }
            if let Some(max) = max_cost.filter(|max| cost >= *max) {
                return Err(format!("{LIMIT_ERROR}: {who} may spend ${max} a {period} and has spent ${cost:.4}. It resets {reset}."));
            }
        }
    }
    let mut recent = runtime.recent_requests.0.lock().unwrap();
    let now = Instant::now();
    let rated: Vec<_> = limits.iter().filter_map(|l| Some(((l.scope.clone(), l.target_id), l.values.requests_per_minute?))).collect();
    for (key, max) in &rated {
        let times = recent.entry(key.clone()).or_default();
        while times.front().is_some_and(|t| now.duration_since(*t) >= MINUTE) {
            times.pop_front();
        }
        if times.len() as i64 >= *max {
            let wait = times.front().map_or(MINUTE, |t| MINUTE - now.duration_since(*t)).as_secs() + 1;
            return Err(format!("{LIMIT_ERROR}: {} may send {max} requests a minute. Try again in {wait}s.", who(&key.0, key.1)));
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
        let set = |scope: &str, target_id, rpm, day, month| db.set_usage_limit(SetUsageLimitRequest { scope: scope.into(), target_id, values: LimitValues { requests_per_minute: rpm, tokens_per_day: day, tokens_per_month: month, ..Default::default() } });
        let log = |prefix: &str, tokens, status_code, created_at| db.add_log(&RequestLogRecord {
            id: 0, user_id: ann, username: None, display_name: None, api_key_prefix: prefix.into(), endpoint: "/v1/messages".into(),
            model: None, input_text: String::new(), output_text: String::new(), input_tokens: tokens, output_tokens: 1,
            status_code, error_message: None, created_at, cached_tokens: None, tokens_per_second: None,
        }).unwrap();
        let runtime = ModelRuntime::new();
        let ask = |user_id, source: &str| admit(&db, &runtime, &TaskOwner::new(user_id, source, "/v1/messages"));

        // Usage is reported without any limit set; anonymous requests only once there are some.
        assert_eq!(db.user_usage(None).unwrap().iter().map(|u| u.usage.target_id).collect::<Vec<_>>(), [ann, bob]);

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
        assert!(set("user", bob, Some(-1), None, None).is_err());
        assert!(set("key", key.id, Some(0), None, None).is_err());
        assert!(set("team", bob, Some(1), None, None).is_err());

        db.delete_api_key(key.id).unwrap();
        db.delete_user(ann).unwrap();
        assert!(db.usage_limits(None).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn default_limits_cover_every_user_and_anonymous_requests() {
        let dir = std::env::temp_dir().join(generate_secret("llmeter-limits-test"));
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let user = |name: &str| db.create_user(CreateUserRequest { username: name.into(), display_name: name.into(), password: "Str0ng!Passw0rd".into(), role: "user".into() }).unwrap().id;
        let (ann, bob) = (user("ann"), user("bob"));
        let set = |target_id, day, month| db.set_usage_limit(SetUsageLimitRequest { scope: "user".into(), target_id, values: LimitValues { cost_per_day: day, cost_per_month: month, ..Default::default() } });
        let log = |user_id, model: &str, tokens| db.add_log(&RequestLogRecord {
            id: 0, user_id, username: None, display_name: None, api_key_prefix: "anonymous".into(), endpoint: "/v1/messages".into(),
            model: Some(model.into()), input_text: String::new(), output_text: String::new(), input_tokens: tokens, output_tokens: tokens,
            status_code: 200, error_message: None, created_at: now_ts(), cached_tokens: None, tokens_per_second: None,
        }).unwrap();
        let runtime = ModelRuntime::new();
        let ask = |user_id| admit(&db, &runtime, &TaskOwner::new(user_id, "anonymous", "/v1/messages"));
        db.set_model_price(SetModelPriceRequest { model: "m".into(), input_per_million: Some(1.0), output_per_million: Some(3.0) }).unwrap();

        // Everyone gets the default, each with their own count. A second copy has the same price.
        set(EVERY_USER, Some(4.0), None).unwrap();
        log(ann, "m:2", 1_000_000);
        log(bob, "m", 500_000);
        assert!(ask(ann).unwrap_err().contains("this user may spend $4 a day"));
        ask(bob).unwrap();
        // A model without a price costs nothing here.
        log(bob, "free", 9_000_000);
        ask(bob).unwrap();

        // Anonymous requests share one count, with the default or limits of their own.
        ask(ANONYMOUS_USER).unwrap();
        log(ANONYMOUS_USER, "m", 1_000_000);
        assert!(ask(ANONYMOUS_USER).unwrap_err().contains("anonymous access"));
        set(ANONYMOUS_USER, Some(10.0), Some(4.0)).unwrap();
        assert!(ask(ANONYMOUS_USER).unwrap_err().contains("a month"));

        // The app sends whole numbers and nulls next to the target.
        let input = serde_json::json!({ "scope": "user", "target_id": bob, "cost_per_day": 2, "cost_per_month": null, "tokens_per_day": 5, "tokens_per_month": null, "requests_per_minute": null });
        db.set_usage_limit(serde_json::from_value(input).unwrap()).unwrap();
        assert!(ask(bob).is_err());

        // A user's own limit replaces the default; 0 switches it off.
        set(bob, Some(1.5), None).unwrap();
        assert!(ask(bob).is_err());
        set(ann, Some(0.0), None).unwrap();
        ask(ann).unwrap();
        assert!(set(EVERY_USER, Some(0.0), None).is_err());
        assert!(set(bob, Some(f64::NAN), None).is_err());

        // The usage report lists everyone, one user only themselves, and says what has no price.
        db.delete_api_key(db.create_api_key(ann, "unused".into()).unwrap().record.id).unwrap();
        let used = db.user_usage(None).unwrap();
        assert_eq!(used.iter().map(|u| (u.usage.target_id, u.username.as_deref(), u.usage.tokens_today, u.usage.unpriced_tokens_this_month)).collect::<Vec<_>>(),
            [(ANONYMOUS_USER, None, 2_000_000, 0), (ann, Some("ann"), 2_000_000, 0), (bob, Some("bob"), 19_000_000, 18_000_000)]);
        assert_eq!(db.user_usage(Some(bob)).unwrap().iter().map(|u| u.usage.target_id).collect::<Vec<_>>(), [bob]);

        let listed = db.usage_limits(None).unwrap();
        assert_eq!(listed.iter().map(|l| (l.target_id, l.values.cost_per_day, l.cost_today)).collect::<Vec<_>>(),
            [(EVERY_USER, Some(4.0), 0.0), (ANONYMOUS_USER, Some(10.0), 4.0), (ann, None, 4.0), (bob, Some(1.5), 2.0)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
