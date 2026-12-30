//! Reasoning effort: how much a thinking model thinks before it answers.
//!
//! Every model spells this differently, and a chat template may refuse a level it does not
//! know (Qwen3.8 takes low / medium / xhigh, Qwen4 low / high / xhigh). So the levels are
//! read from the model's own chat template when it loads, and a request is moved to the
//! nearest level the model has before it is sent on.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Turns thinking off.
pub const NONE: &str = "none";
/// Every level above `none`, weakest first.
pub const LEVELS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];

/// What a model's chat template lets a request choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningSupport {
    /// Levels the model tells apart, weakest first. Empty means thinking is only on or off.
    pub levels: Vec<String>,
    /// Template variable that switches thinking on and off. `None` means it cannot be turned off.
    pub toggle: Option<String>,
    /// Level the template uses when a request names none. `None` = not stated.
    #[serde(default)]
    pub default_effort: Option<String>,
    /// Whether the model thinks when a request does not say. `None` = could not be told.
    #[serde(default)]
    pub default_enabled: Option<bool>,
}

impl ReasoningSupport {
    /// The effort this model really runs with when asked for `effort`.
    pub fn effective(&self, effort: &str) -> Option<String> {
        if self.levels.is_empty() || (effort == NONE && self.toggle.is_some()) {
            return Some(effort.to_string());
        }
        nearest(effort, &self.levels)
    }
}

pub fn validate(effort: &str) -> Result<(), String> {
    if effort == NONE || LEVELS.contains(&effort) {
        return Ok(());
    }
    Err(format!("reasoning_effort must be one of none, {}", LEVELS.join(", ")))
}

/// Reads the reasoning options out of a Jinja chat template. `None` when it has none.
pub fn detect(template: &str) -> Option<ReasoningSupport> {
    let toggle = if template.contains("enable_thinking") {
        Some("enable_thinking".to_string())
    } else if [" thinking is defined", " thinking is not defined"].iter().any(|s| template.contains(s)) {
        Some("thinking".to_string())
    } else {
        None
    };
    let levels = if template.contains("reasoning_effort") { template_levels(template) } else { Vec::new() };
    if toggle.is_none() && levels.is_empty() {
        return None;
    }
    let default_effort = template_default_effort(template).filter(|l| levels.contains(l));
    let default_enabled = match &toggle {
        None => Some(true),
        Some(toggle) => template_default_toggle(template, toggle, default_effort.is_some()),
    };
    Some(ReasoningSupport { levels, toggle, default_effort, default_enabled })
}

/// One space between words and none around `|`, so one spelling matches however it is laid out.
fn normalized(template: &str) -> String {
    let text = template.replace("{%-", "{%").replace("-%}", "%}").replace('"', "'").replace('|', " | ");
    text.split_whitespace().collect::<Vec<_>>().join(" ").replace(" | ", "|").replace("%} {%", "%}{%")
}

/// The one value all of `found` agree on.
fn agreed<T: PartialEq>(mut found: impl Iterator<Item = T>) -> Option<T> {
    let first = found.next()?;
    found.all(|other| other == first).then_some(first)
}

/// Only spellings that state the default outright are read; anything else stays unknown.
fn template_default_effort(template: &str) -> Option<String> {
    let text = normalized(template);
    let spellings = [
        "reasoning_effort|default('",
        "reasoning_effort is not none else '",
        "reasoning_effort is defined else '",
        "reasoning_effort is not defined %}{% set reasoning_effort = '",
        "reasoning_effort is undefined %}{% set reasoning_effort = '",
    ];
    let found = spellings.iter().flat_map(|s| text.split(s).skip(1)).filter_map(|rest| rest.split('\'').next());
    agreed(found).map(str::to_string)
}

fn template_default_toggle(template: &str, toggle: &str, has_default_effort: bool) -> Option<bool> {
    let text = normalized(template);
    let spellings = [
        (format!("{toggle}|default(true"), true),
        (format!("{toggle}|default(false"), false),
        // Only an explicit false stops it, or only an explicit true starts it.
        (format!("{toggle} is defined and {toggle} is false"), true),
        (format!("{toggle} is defined and not {toggle}"), true),
        (format!("{toggle} is undefined or {toggle}"), true),
        (format!("{toggle} is not defined or {toggle}"), true),
        (format!("{toggle} is defined and {toggle} is true"), false),
        (format!("{toggle} is defined and {toggle} %}}"), false),
        (format!("{toggle} is defined %}}{{% set {toggle} = false"), false),
        (format!("{toggle} is not defined %}}{{% set {toggle} = false"), false),
        (format!("{toggle} is defined %}}{{% set {toggle} = true"), true),
        (format!("{toggle} is not defined %}}{{% set {toggle} = true"), true),
        // Qwen4: left open on purpose, and then the default effort applies.
        (format!("{toggle}|default(none"), true),
    ];
    let skip_open = usize::from(!has_default_effort);
    agreed(spellings[..spellings.len() - skip_open].iter().filter(|(s, _)| text.contains(s.as_str())).map(|(_, on)| *on))
}

/// Levels a template accepts: the list it checks against (`reasoning_effort not in ('low', ...)`)
/// or, without such a check, the usual three plus any other level it compares with.
fn template_levels(template: &str) -> Vec<String> {
    let mut checked: Vec<&str> = Vec::new();
    let mut compared: Vec<&str> = vec!["low", "medium", "high"];
    for (pos, name) in template.match_indices("reasoning_effort") {
        let rest = template[pos + name.len()..].trim_start();
        let list = rest
            .strip_prefix("not in")
            .or_else(|| rest.strip_prefix("in"))
            .map(str::trim_start)
            .filter(|r| r.starts_with(['(', '[']));
        if let Some(list) = list {
            let list = &list[..list.find([')', ']']).unwrap_or(list.len())];
            checked.extend(quoted_levels(list));
        } else if let Some(name) = rest.strip_prefix("not in ").or_else(|| rest.strip_prefix("in ")) {
            // Muse Glimmer: the list or map it checks against is a variable.
            let end = name.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(name.len());
            if let Some((_, value)) = template.split_once(&format!("set {} = ", &name[..end])) {
                checked.extend(quoted_levels(&value[..value.find("%}").unwrap_or(value.len())]));
            }
        } else if let Some(value) = rest.strip_prefix("==") {
            let value = &value[..value.find("%}").unwrap_or(value.len())];
            compared.extend(quoted_levels(value).into_iter().take(1));
        }
    }
    let found = if checked.is_empty() { compared } else { checked };
    LEVELS.iter().filter(|l| found.contains(l)).map(|l| l.to_string()).collect()
}

fn quoted_levels(text: &str) -> Vec<&str> {
    text.split(['\'', '"']).skip(1).step_by(2).filter(|s| LEVELS.contains(s)).collect()
}

/// The level in `levels` closest to `effort`; a tie goes to the stronger one.
fn nearest<S: AsRef<str>>(effort: &str, levels: &[S]) -> Option<String> {
    let rank = |level: &str| LEVELS.iter().position(|l| *l == level).map_or(-1, |i| i as i32);
    let wanted = rank(effort);
    levels
        .iter()
        .map(|l| l.as_ref())
        .min_by_key(|l| ((rank(l) - wanted).abs(), -rank(l)))
        .map(str::to_string)
}

/// Replaces `reasoning_effort` in a chat payload with the template variables this model
/// understands. `default` (the model's load setting) applies when the request names none.
/// A model without reasoning options is sent neither.
pub fn apply(payload: &mut serde_json::Value, default: Option<&str>, support: Option<&ReasoningSupport>) {
    let Some(body) = payload.as_object_mut() else { return };
    // Always taken out: newer llama-server hands it to the template unchecked.
    let requested = body.remove("reasoning_effort");
    let effort = requested.as_ref().and_then(|v| v.as_str()).or(default);
    let (Some(effort), Some(support)) = (effort, support) else { return };
    let off = effort == NONE && support.toggle.is_some();
    let mut kwargs = serde_json::Map::new();
    if let Some(toggle) = &support.toggle {
        kwargs.insert(toggle.clone(), serde_json::json!(!off));
    }
    if !off {
        if let Some(level) = nearest(effort, &support.levels) {
            kwargs.insert("reasoning_effort".into(), serde_json::json!(level));
        }
    }
    body.insert("chat_template_kwargs".into(), kwargs.into());
}

/// Claude's `output_config.effort` for a request, or `None` for models without the parameter.
/// Claude has no `none` here, so that becomes `low`.
pub fn claude_effort(model: &str, effort: &str) -> Option<String> {
    let has = |names: &[&str]| names.iter().any(|name| model.contains(name));
    let levels: &[&str] = if has(&["opus-4-5"]) {
        &["low", "medium", "high"]
    } else if has(&["opus-4-6", "sonnet-4-6"]) {
        &["low", "medium", "high", "max"]
    } else if has(&["opus-4-7", "opus-4-8", "opus-5", "sonnet-5", "haiku-5", "fable-5"]) {
        &["low", "medium", "high", "xhigh", "max"]
    } else {
        return None;
    };
    nearest(effort, levels)
}

/// The chat template of an MLX model folder.
pub fn mlx_chat_template(dir: &Path) -> Option<String> {
    if let Ok(template) = std::fs::read_to_string(dir.join("chat_template.jinja")) {
        return Some(template);
    }
    ["chat_template.json", "tokenizer_config.json"].iter().find_map(|name| {
        let config: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(name)).ok()?).ok()?;
        match config.get("chat_template")? {
            serde_json::Value::String(template) => Some(template.clone()),
            // Several named templates: chats use the one called "default".
            serde_json::Value::Array(named) => named
                .iter()
                .find(|t| t["name"] == "default")
                .and_then(|t| t["template"].as_str())
                .map(str::to_string),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn support(levels: &[&str], toggle: Option<&str>) -> ReasoningSupport {
        ReasoningSupport { levels: levels.iter().map(|s| s.to_string()).collect(), toggle: toggle.map(Into::into), default_effort: None, default_enabled: None }
    }

    /// Levels and toggle only; the defaults have their own test.
    fn options(template: &str) -> Option<ReasoningSupport> {
        detect(template).map(|s| ReasoningSupport { default_effort: None, default_enabled: None, ..s })
    }

    #[test]
    fn defaults_are_read_only_where_the_template_states_them() {
        let defaults = |template: &str| detect(template).map(|s| (s.default_effort, s.default_enabled)).unwrap();
        let level = |l: &str| Some(l.to_string());
        // Qwen4
        let qwen4 = "{%- set enable_thinking = enable_thinking | default(none) -%}\n{%- if reasoning_effort is not none and reasoning_effort not in ('xhigh', 'high', 'low', 'off') -%}\
            {%- set effort = reasoning_effort if reasoning_effort is not none else 'high' -%}";
        assert_eq!(defaults(qwen4), (level("high"), Some(true)));
        // Qwen3.8
        let qwen38 = "{%- if enable_thinking is undefined or enable_thinking is true %}{%- set r = reasoning_effort|default('xhigh') %}{% if r not in ('xhigh') %}{% endif %}{% if reasoning_effort == 'xhigh' %}";
        assert_eq!(defaults(qwen38), (level("xhigh"), Some(true)));
        // Qwen3.5, Gemma 4, DeepSeek
        assert_eq!(defaults("{%- if enable_thinking is defined and enable_thinking is false %}"), (None, Some(true)));
        assert_eq!(defaults("{%- set enable_thinking = enable_thinking | default(false) -%}"), (None, Some(false)));
        assert_eq!(defaults("{% if not thinking is defined %}{% set thinking = false %}{% endif %}"), (None, Some(false)));
        // gpt-oss
        assert_eq!(defaults("{%- if reasoning_effort is not defined %}\n  {%- set reasoning_effort = \"medium\" %}"), (level("medium"), Some(true)));
        // Not stated, or stated twice differently.
        assert_eq!(defaults("{% if enable_thinking %}x{% endif %}"), (None, None));
        assert_eq!(defaults("{{ enable_thinking|default(true) }}{{ enable_thinking|default(false) }}"), (None, None));
    }

    #[test]
    fn levels_come_from_the_chat_template() {
        // Qwen3.8: checks the level through a derived variable and refuses the others.
        let qwen = "{%- if enable_thinking is undefined or enable_thinking is true %}{%- set resolved_reasoning_effort = reasoning_effort|default('xhigh') %}\
            {%- if resolved_reasoning_effort not in ('xhigh', 'medium', 'low') %}{{- raise_exception('no') }}{%- endif %}{%- if resolved_reasoning_effort == 'low' %}";
        assert_eq!(options(qwen), Some(support(&["low", "medium", "xhigh"], Some("enable_thinking"))));
        // Gemma: thinking is only on or off.
        assert_eq!(
            options("{%- set enable_thinking = enable_thinking | default(false) -%}"),
            Some(support(&[], Some("enable_thinking")))
        );
        // gpt-oss: prints whatever level it is given and cannot stop thinking.
        let gpt_oss = "{%- if reasoning_effort is not defined %}{%- set reasoning_effort = \"medium\" %}{%- endif %}{{- \"Reasoning: \" + reasoning_effort }}";
        assert_eq!(options(gpt_oss), Some(support(&["low", "medium", "high"], None)));
        // Muse Glimmer: looks the level up in a map and cannot stop thinking.
        let muse = "{%- set reasoning_effort = reasoning_effort | default('xhigh', true) -%}\n{%- set reasoning_effort_map = {'low': 8, 'medium': 32, 'high': 256, 'xhigh': 512} -%}\n\
            {%- if not (reasoning_effort is string and reasoning_effort in reasoning_effort_map) -%}{{- raise_exception('no') -}}{%- endif -%}";
        assert_eq!(options(muse), Some(support(&["low", "medium", "high", "xhigh"], None)));
        assert_eq!(detect(muse).unwrap().default_effort.as_deref(), Some("xhigh"));
        // DeepSeek style: a bare `thinking` switch and one special level.
        let deepseek = "{% if not thinking is defined %}{% set thinking = false %}{% endif %}{% if reasoning_effort == 'max' %}x{% endif %}";
        assert_eq!(options(deepseek), Some(support(&["low", "medium", "high", "max"], Some("thinking"))));
        assert_eq!(options("{{ messages[0].content }}"), None);
    }

    #[test]
    fn effort_becomes_template_variables_the_model_accepts() {
        let run = |payload: serde_json::Value, default: Option<&str>, s: Option<&ReasoningSupport>| {
            let mut payload = payload;
            apply(&mut payload, default, s);
            payload
        };
        let qwen = support(&["low", "medium", "xhigh"], Some("enable_thinking"));
        let kwargs = |v: serde_json::Value| json!({ "chat_template_kwargs": v });
        // An unsupported level moves to the nearest one instead of failing in the template.
        assert_eq!(run(json!({"reasoning_effort":"high"}), None, Some(&qwen)), kwargs(json!({"enable_thinking":true,"reasoning_effort":"xhigh"})));
        assert_eq!(run(json!({"reasoning_effort":"minimal"}), None, Some(&qwen)), kwargs(json!({"enable_thinking":true,"reasoning_effort":"low"})));
        assert_eq!(run(json!({"reasoning_effort":"none"}), None, Some(&qwen)), kwargs(json!({"enable_thinking":false})));
        // The request wins over the load setting; without either the template decides.
        assert_eq!(run(json!({"reasoning_effort":"medium"}), Some("low"), Some(&qwen)), kwargs(json!({"enable_thinking":true,"reasoning_effort":"medium"})));
        assert_eq!(run(json!({}), Some("low"), Some(&qwen)), kwargs(json!({"enable_thinking":true,"reasoning_effort":"low"})));
        assert_eq!(run(json!({}), None, Some(&qwen)), json!({}));
        // On/off models, models that always think, and models without reasoning.
        assert_eq!(run(json!({"reasoning_effort":"low"}), None, Some(&support(&[], Some("thinking")))), kwargs(json!({"thinking":true})));
        assert_eq!(run(json!({"reasoning_effort":"none"}), None, Some(&support(&["low", "high"], None))), kwargs(json!({"reasoning_effort":"low"})));
        assert_eq!(run(json!({"reasoning_effort":"high"}), Some("low"), None), json!({}));
    }

    #[test]
    fn claude_effort_follows_the_model() {
        assert_eq!(claude_effort("claude-opus-4-6", "xhigh").as_deref(), Some("max"));
        assert_eq!(claude_effort("claude-sonnet-4-6", "none").as_deref(), Some("low"));
        assert_eq!(claude_effort("claude-haiku-4-5-20251001", "high"), None);
    }

    #[test]
    fn unknown_levels_are_refused() {
        assert!(validate("none").is_ok() && validate("xhigh").is_ok());
        assert!(validate("extreme").is_err());
    }
}
