use crate::types::{ModelLoadSettings, ModelRecord, SettingsRecord, KV_CACHE_TYPES, LOAD_MODES, MLX_KV_BITS};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeBackend {
    LlamaCpp,
    Mlx,
    /// MLX embedding models: `python/serve_embeddings.py` on mlx-vlm.
    MlxEmbeddings,
}

const SERVE_EMBEDDINGS_SCRIPT: &str = include_str!("../python/serve_embeddings.py");
/// Longest input an MLX embedding model accepts, whatever its config allows.
pub const MLX_EMBEDDINGS_MAX_TOKENS: u32 = 8192;

impl RuntimeBackend {
    pub fn for_format(format: &str) -> Result<Self, String> {
        match format {
            "gguf" => Ok(Self::LlamaCpp),
            "mlx" => Ok(Self::Mlx),
            _ => Err(format!(
                "Unsupported model format '{format}'. Expected GGUF or MLX."
            )),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::LlamaCpp => "llama-server",
            Self::Mlx => "mlx-lm",
            Self::MlxEmbeddings => "mlx-vlm embeddings",
        }
    }
}

pub fn launch_command(
    backend: RuntimeBackend,
    model: &ModelRecord,
    settings: &SettingsRecord,
    port: u16,
    context_length: Option<u32>,
    n_threads: Option<u32>,
    load_settings: &Option<ModelLoadSettings>,
    draft_model_path: Option<&str>,
) -> Result<(PathBuf, Vec<String>), String> {
    if backend == RuntimeBackend::MlxEmbeddings {
        inspect_mlx_directory(Path::new(&model.path))?;
        let python = settings.mlx_python_path.as_deref().ok_or("MLX requires an Apple Silicon Mac.")?;
        return Ok((
            PathBuf::from(python),
            vec![
                "-c".into(),
                SERVE_EMBEDDINGS_SCRIPT.into(),
                "--model".into(),
                model.path.clone(),
                "--host".into(),
                "127.0.0.1".into(),
                "--port".into(),
                port.to_string(),
                "--max-tokens".into(),
                context_length.unwrap_or(MLX_EMBEDDINGS_MAX_TOKENS).to_string(),
            ],
        ));
    }
    if backend == RuntimeBackend::Mlx {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err("MLX requires an Apple Silicon Mac.".into());
        }
        inspect_mlx_directory(Path::new(&model.path))?;
        if model.mmproj_path.is_some()
            || load_settings.as_ref().is_some_and(|s| s.enable_embeddings)
        {
            return Err("mlx-lm supports text generation here; embeddings and GGUF projectors require llama.cpp.".into());
        }
        // mlx-lm derives the usable context from the model configuration and
        // keeps reusable prompt KV entries in its server-side LRUPromptCache.
        // The llama.cpp thread setting has no MLX equivalent.
        let python = settings
            .mlx_python_path
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or("python3");
        let mut args: Vec<String> = vec![
            "-m".into(),
            "mlx_lm".into(),
            "server".into(),
            "--model".into(),
            model.path.clone(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
        ];
        if let Some(settings) = load_settings {
            args.extend(mlx_memory_args(settings, || {
                crate::llama_bundle::run_help(Path::new(python), &["-m", "mlx_lm", "server", "--help"])
            })?);
        }
        return Ok((PathBuf::from(python), args));
    }
    if !Path::new(&model.path).is_file() {
        return Err(format!(
            "GGUF model file '{}' is missing. For MLX, the model path must be an existing folder containing config.json and safetensors weights.",
            model.path
        ));
    }
    let executable = crate::llama_bundle::resolve_llama_server(settings.llama_cpp_path.as_deref())?;
    // Build the arg list separately so we can log the full command.
    let mut args: Vec<String> = vec![
        "-m".into(),
        model.path.clone(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--log-disable".into(),
        // Required for llama-server to render `tools` into the prompt and parse the
        // model's calls back out as OpenAI `tool_calls`.
        "--jinja".into(),
        // Explicit slot count so queueing in ModelRuntime matches what the server can run.
        // A unified KV buffer keeps --ctx-size as the total pool instead of splitting it
        // per slot, so memory use does not grow with the slot count.
        "--parallel".into(),
        settings.concurrency().to_string(),
        "--kv-unified".into(),
        "--cont-batching".into(),
    ];
    acceleration_args(&executable, load_settings.as_ref(), draft_model_path, &mut args)?;
    if let Some(settings) = load_settings {
        args.extend(memory_args(settings, draft_model_path.is_some(), || crate::llama_bundle::help_text(&executable))?);
    }
    if let Some(ctx) = context_length {
        args.push("--ctx-size".into());
        args.push(ctx.to_string());
    }
    if let Some(threads) = n_threads {
        args.push("--threads".into());
        args.push(threads.to_string());
    }
    if let Some(settings) = &load_settings {
        args.push("--temp".into());
        args.push(settings.temperature.to_string());
        if settings.limit_response_length {
            if let Some(max_tokens) = settings.max_tokens {
                args.push("--n-predict".into());
                args.push(max_tokens.to_string());
            }
        }
        if let Some(top_k) = settings.top_k {
            args.push("--top-k".into());
            args.push(top_k.to_string());
        }
        if settings.repeat_penalty_enabled {
            if let Some(repeat_penalty) = settings.repeat_penalty {
                args.push("--repeat-penalty".into());
                args.push(repeat_penalty.to_string());
            }
        }
        if settings.presence_penalty_enabled {
            if let Some(presence_penalty) = settings.presence_penalty {
                args.push("--presence-penalty".into());
                args.push(presence_penalty.to_string());
            }
        }
        if settings.top_p_enabled {
            if let Some(top_p) = settings.top_p {
                args.push("--top-p".into());
                args.push(top_p.to_string());
            }
        }
        if settings.min_p_enabled {
            if let Some(min_p) = settings.min_p {
                args.push("--min-p".into());
                args.push(min_p.to_string());
            }
        }
        if settings.enable_embeddings {
            args.push("--embedding".into());
            if let Some(pooling) = &settings.pooling {
                args.push("--pooling".into());
                args.push(pooling.clone());
            }
        }
    }

    if let Some(mmproj) = &model.mmproj_path {
        args.push("--mmproj".into());
        args.push(mmproj.clone());
    }

    Ok((executable, args))
}

/// Adds the model's "Acceleration" options (prompt-cache reuse, KV cache quantization,
/// flash attention, speculative decoding) to a llama-server command line. Flags whose
/// spelling changed between llama.cpp releases are chosen from the binary's `--help`.
fn acceleration_args(
    executable: &Path,
    settings: Option<&ModelLoadSettings>,
    draft_model_path: Option<&str>,
    args: &mut Vec<String>,
) -> Result<(), String> {
    let mut push = |flag: &str, value: Option<String>| {
        args.push(flag.into());
        if let Some(value) = value {
            args.push(value);
        }
    };
    // Reuse a shared prompt prefix (e.g. a system prompt) across requests via KV shifting.
    // Without saved settings keep the long-standing default of 256.
    let cache_reuse = settings.map_or(Some(256), |s| s.cache_reuse);
    if let Some(n) = cache_reuse.filter(|n| *n > 0) {
        push("--cache-reuse", Some(n.to_string()));
    }
    let Some(settings) = settings else { return Ok(()) };

    let flash = settings.flash_attention.as_deref().unwrap_or("auto");
    if !matches!(flash, "auto" | "on" | "off") {
        return Err(format!("Unknown flash attention mode '{flash}'. Use auto, on or off."));
    }
    let kv_type = |name: &str, value: &Option<String>| -> Result<Option<String>, String> {
        match value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) if KV_CACHE_TYPES.contains(&v) => Ok(Some(v.to_string())),
            Some(v) => Err(format!("Unsupported KV cache type for {name}: '{v}'.")),
        }
    };
    let type_k = kv_type("K", &settings.cache_type_k)?;
    let type_v = kv_type("V", &settings.cache_type_v)?;
    if flash == "off" && type_v.as_deref().is_some_and(|v| v != "f16") {
        return Err("A quantized V cache needs flash attention. Set Flash Attention to Auto or On, or keep the V cache at f16.".into());
    }

    if flash != "auto" {
        let help = crate::llama_bundle::help_text(executable);
        if help.contains("on|off|auto") || help.is_empty() {
            push("--flash-attn", Some(flash.into()));
        } else if flash == "on" {
            // Older llama.cpp builds take -fa as a plain switch (off by default).
            push("--flash-attn", None);
        }
    }
    if let Some(t) = type_k {
        push("--cache-type-k", Some(t));
    }
    if let Some(t) = type_v {
        push("--cache-type-v", Some(t));
    }
    if let Some(mib) = settings.cache_ram_mib {
        let help = crate::llama_bundle::help_text(executable);
        if help.is_empty() || help.contains("--cache-ram") {
            push("--cache-ram", Some(mib.to_string()));
        }
    }
    if let Some(draft) = draft_model_path {
        let help = crate::llama_bundle::help_text(executable);
        push("--model-draft", Some(draft.to_string()));
        // Newer llama.cpp picks the speculative type explicitly; a plain small model of the
        // same family is "draft-simple".
        if help.contains("--spec-type") && help.contains("draft-simple") {
            push("--spec-type", Some("draft-simple".into()));
        }
        if let Some(n) = settings.draft_max.filter(|n| *n > 0) {
            let flag = if help.contains("--spec-draft-n-max") { "--spec-draft-n-max" } else { "--draft-max" };
            push(flag, Some(n.to_string()));
        }
    }
    Ok(())
}

/// Fails when the user asked for an option this engine build does not have, instead of
/// loading the model without it. An empty help text (it could not be read) passes.
fn require_flag(help: &str, flag: &str, option: &str, engine: &str) -> Result<(), String> {
    if help.is_empty() || help.contains(flag) {
        return Ok(());
    }
    Err(format!("The installed {engine} has no {flag} option, which \"{option}\" needs. Update {engine}, or clear that option."))
}

/// llama-server flags for the "Memory" load options.
fn memory_args(settings: &ModelLoadSettings, has_draft: bool, help: impl FnOnce() -> String) -> Result<Vec<String>, String> {
    let load_mode = settings.load_mode.as_deref();
    if let Some(mode) = load_mode.filter(|m| !LOAD_MODES.contains(m)) {
        return Err(format!("Unknown weight loading mode '{mode}'. Use {}.", LOAD_MODES.join(", ")));
    }
    if settings.lazy_tensors && load_mode.is_some_and(|m| m != "mmap") {
        return Err("Reading embeddings from disk on demand needs memory-mapped weights. Set Weight loading to Auto or Memory-map.".into());
    }
    let draft_type = settings.draft_cache_type.as_deref().filter(|_| has_draft);
    if let Some(t) = draft_type.filter(|t| !KV_CACHE_TYPES.contains(t)) {
        return Err(format!("Unsupported KV cache type for the draft model: '{t}'."));
    }

    let mut args: Vec<String> = Vec::new();
    let mut push = |flag: &str, value: Option<String>| {
        args.push(flag.into());
        args.extend(value);
    };
    if let Some(n) = settings.prompt_batch_size.filter(|n| *n > 0) {
        // The logical batch (default 2048) caps the physical one.
        if n > 2048 {
            push("--batch-size", Some(n.to_string()));
        }
        push("--ubatch-size", Some(n.to_string()));
    }
    if let Some(n) = settings.n_gpu_layers {
        push("--n-gpu-layers", Some(n.to_string()));
    }
    if settings.kv_on_cpu {
        push("--no-kv-offload", None);
    }
    if let Some(t) = draft_type {
        push("--cache-type-k-draft", Some(t.into()));
        push("--cache-type-v-draft", Some(t.into()));
    }

    let n_cpu_moe = settings.n_cpu_moe.filter(|n| *n > 0);
    let sleep = settings.sleep_idle_secs.filter(|n| *n > 0);
    if load_mode.is_none() && !settings.lazy_tensors && settings.ctx_checkpoints.is_none() && n_cpu_moe.is_none() && sleep.is_none() {
        return Ok(args);
    }
    // The flags below are newer or were renamed, so look at what this build has.
    let help = help();
    let engine = "llama-server";
    let mut push = |flag: &str, value: Option<String>| {
        args.push(flag.into());
        args.extend(value);
    };
    if let Some(mode) = load_mode {
        if help.is_empty() || help.contains("--load-mode") {
            push("--load-mode", Some(mode.into()));
        } else if mode == "none" {
            push("--no-mmap", None);
        } else if mode == "mlock" {
            push("--mlock", None);
        }
    }
    if settings.lazy_tensors {
        require_flag(&help, "--lazy-mode", "Read embeddings from disk", engine)?;
        push("--lazy-mode", Some("on".into()));
    }
    if let Some(n) = settings.ctx_checkpoints {
        require_flag(&help, "--ctx-checkpoints", "Context checkpoints", engine)?;
        push("--ctx-checkpoints", Some(n.to_string()));
    }
    if let Some(n) = n_cpu_moe {
        require_flag(&help, "--n-cpu-moe", "MoE layers in system RAM", engine)?;
        push("--n-cpu-moe", Some(n.to_string()));
    }
    if let Some(n) = sleep {
        require_flag(&help, "--sleep-idle-seconds", "Sleep when idle", engine)?;
        push("--sleep-idle-seconds", Some(n.to_string()));
    }
    Ok(args)
}

/// `mlx_lm server` flags for the "Memory" load options.
fn mlx_memory_args(settings: &ModelLoadSettings, help: impl FnOnce() -> String) -> Result<Vec<String>, String> {
    let mut wanted: Vec<(&str, &str, String)> = Vec::new();
    if let Some(bits) = settings.kv_bits {
        if !MLX_KV_BITS.contains(&bits) {
            return Err(format!("Unsupported KV cache quantization: {bits} bits. Use 8, 6, 4, 3 or 2."));
        }
        wanted.push(("--kv-bits", "KV cache quantization", bits.to_string()));
        // Quantize from the first token. Some models' caches cannot be quantized, and mlx-lm
        // only finds out when it tries; this way the warmup request fails at load time
        // instead of the first long conversation (mlx-lm's own default is 5000 tokens).
        wanted.push(("--quantized-kv-start", "KV cache quantization", "0".into()));
    }
    if let Some(n) = settings.prompt_cache_count {
        wanted.push(("--prompt-cache-size", "Prompt caches kept", n.to_string()));
    }
    if let Some(mib) = settings.cache_ram_mib.filter(|n| *n >= 0) {
        wanted.push(("--prompt-cache-bytes", "Prompt cache limit", (mib as u64 * 1024 * 1024).to_string()));
    }
    if let Some(n) = settings.prompt_batch_size.filter(|n| *n > 0) {
        wanted.push(("--prefill-step-size", "Prompt batch size", n.to_string()));
    }
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let help = help();
    let mut args = Vec::new();
    for (flag, option, value) in wanted {
        require_flag(&help, flag, option, "mlx-lm")?;
        args.push(flag.to_string());
        args.push(value);
    }
    Ok(args)
}

/// Validate a local model snapshot, including all indexed weight shards.
/// Architecture compatibility is checked by mlx-lm when it loads the model.
pub fn inspect_mlx_directory(path: &Path) -> Result<(i64, Option<u32>), String> {
    let read_json = |name: &str| -> Result<serde_json::Value, String> {
        let bytes =
            std::fs::read(path.join(name)).map_err(|e| format!("Missing MLX {name}: {e}"))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid MLX {name}: {e}"))
    };
    let config = read_json("config.json")?;
    if config.get("model_type").and_then(|v| v.as_str()).is_none() {
        return Err("MLX config.json must include model_type.".into());
    }
    read_json("tokenizer_config.json")?;
    if !path.join("tokenizer.json").is_file() && !path.join("tokenizer.model").is_file() {
        return Err("MLX folder requires tokenizer.json or tokenizer.model.".into());
    }
    if path.join("model.safetensors.index.json").exists() {
        let index = read_json("model.safetensors.index.json")?;
        let weights = index["weight_map"]
            .as_object()
            .ok_or("MLX weight index is missing weight_map.")?;
        if weights.is_empty() {
            return Err("MLX weight index is empty.".into());
        }
        for shard in weights.values() {
            let shard = shard.as_str().ok_or("Invalid MLX shard name.")?;
            if Path::new(shard).components().count() != 1 || !path.join(shard).is_file() {
                return Err(format!("Missing or invalid MLX weight shard: {shard}"));
            }
        }
    }
    let mut size = 0i64;
    let mut has_weights = false;
    for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let metadata = std::fs::metadata(entry.path()).map_err(|e| e.to_string())?;
        if metadata.is_file() {
            size += metadata.len() as i64;
            has_weights |= entry.path().extension().and_then(|s| s.to_str()) == Some("safetensors");
        }
    }
    if !has_weights {
        return Err("MLX folder contains no .safetensors weights.".into());
    }
    let context = config
        .get("max_position_embeddings")
        .or_else(|| config.get("text_config").and_then(|v| v.get("max_position_embeddings")))
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok());
    Ok((size, context))
}

/// Keep the public runtime alias separate from the engine's model selection.
pub fn prepare_payload(
    backend: RuntimeBackend,
    mut payload: serde_json::Value,
    settings: Option<&ModelLoadSettings>,
    reasoning: Option<&crate::reasoning::ReasoningSupport>,
) -> Result<serde_json::Value, String> {
    if backend == RuntimeBackend::MlxEmbeddings {
        return Err("This is an embedding model. Use /v1/embeddings; it cannot chat.".into());
    }
    crate::reasoning::apply(&mut payload, settings.and_then(|s| s.reasoning_effort.as_deref()), reasoning);
    if backend == RuntimeBackend::LlamaCpp {
        return Ok(payload);
    }
    let body = payload
        .as_object_mut()
        .ok_or("Chat request must be an object.")?;
    body.retain(|_, value| !value.is_null());
    body.insert("model".into(), serde_json::json!("default_model"));
    if let Some(settings) = settings {
        let mut default = |name: &str, value: serde_json::Value| {
            if !value.is_null() {
                body.entry(name).or_insert(value);
            }
        };
        default("temperature", serde_json::json!(settings.temperature));
        if settings.limit_response_length {
            default("max_tokens", serde_json::json!(settings.max_tokens));
        }
        default("top_k", serde_json::json!(settings.top_k));
        if settings.top_p_enabled {
            default("top_p", serde_json::json!(settings.top_p));
        }
        if settings.min_p_enabled {
            default("min_p", serde_json::json!(settings.min_p));
        }
        if settings.repeat_penalty_enabled {
            default("repeat_penalty", serde_json::json!(settings.repeat_penalty));
        }
        if settings.presence_penalty_enabled {
            default(
                "presence_penalty",
                serde_json::json!(settings.presence_penalty),
            );
        }
        if !settings.stop_strings.is_empty() {
            default("stop", serde_json::json!(settings.stop_strings));
        }
    }
    if let Some(value) = body.remove("repeat_penalty") {
        body.insert("repetition_penalty".into(), value);
    }
    if body
        .get("messages")
        .and_then(|v| v.as_array())
        .is_some_and(|messages| {
            messages.iter().any(|m| {
                m["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|p| p["type"] != "text"))
            })
        })
    {
        return Err(
            "mlx-lm supports text messages only. Use a GGUF vision model for images.".into(),
        );
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn routes_formats_and_rejects_unknown_weights() {
        assert_eq!(
            RuntimeBackend::for_format("gguf").unwrap(),
            RuntimeBackend::LlamaCpp
        );
        assert_eq!(
            RuntimeBackend::for_format("mlx").unwrap(),
            RuntimeBackend::Mlx
        );
        assert!(RuntimeBackend::for_format("safetensors").is_err());
    }

    #[test]
    fn mlx_alias_and_sampling_are_adapted_without_changing_gguf() {
        let request = json!({"model":"my-model:2", "temperature":null, "max_tokens":null,
            "repeat_penalty":1.1, "messages":[{"role":"user","content":"Hello"}]});
        assert_eq!(
            prepare_payload(RuntimeBackend::LlamaCpp, request.clone(), None, None).unwrap(),
            request
        );
        let mlx = prepare_payload(RuntimeBackend::Mlx, request, None, None).unwrap();
        assert_eq!(mlx["model"], "default_model");
        assert_eq!(mlx["repetition_penalty"], 1.1);
        assert!(mlx.get("temperature").is_none());
        assert!(mlx.get("repeat_penalty").is_none());
    }

    #[test]
    fn mlx_load_defaults_apply_only_when_request_omits_values() {
        let settings = ModelLoadSettings {
            reasoning_effort: None,
            temperature: 0.7,
            limit_response_length: true,
            max_tokens: Some(64),
            context_overflow: "truncate".into(),
            stop_strings: vec!["END".into()],
            top_k: Some(30),
            repeat_penalty_enabled: true,
            repeat_penalty: Some(1.2),
            presence_penalty_enabled: false,
            presence_penalty: Some(0.8),
            top_p_enabled: true,
            top_p: Some(0.9),
            min_p_enabled: false,
            min_p: None,
            enable_embeddings: false,
            pooling: None,
            lifetime_secs: None,
            ..base_settings()
        };
        let result = prepare_payload(
            RuntimeBackend::Mlx,
            json!({
                "model":"alias", "temperature":0.2, "max_tokens":null, "stop":[]
            }),
            Some(&settings),
            None,
        )
        .unwrap();
        assert_eq!(result["temperature"], 0.2);
        assert_eq!(result["max_tokens"], 64);
        assert_eq!(result["top_k"], 30);
        assert_eq!(result["stop"], json!([]));
        assert!(result["repetition_penalty"].as_f64().unwrap() > 1.19);
        assert!(result.get("presence_penalty").is_none());
    }

    #[test]
    fn mlx_rejects_images_instead_of_silently_dropping_them() {
        assert!(prepare_payload(
            RuntimeBackend::Mlx,
            json!({"messages":[{"content":[{"type":"image_url"}]}]}),
            None,
            None
        )
        .is_err());
        assert!(prepare_payload(RuntimeBackend::MlxEmbeddings, json!({"messages":[]}), None, None).is_err());
    }

    #[test]
    fn mlx_snapshot_requires_all_indexed_shards() {
        let dir = std::env::temp_dir().join(format!(
            "llmeter-mlx-test-{}-{}",
            std::process::id(),
            crate::auth::generate_secret("test")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"model_type":"llama","max_position_embeddings":8192}"#,
        )
        .unwrap();
        std::fs::write(dir.join("tokenizer_config.json"), "{}").unwrap();
        std::fs::write(dir.join("tokenizer.json"), "{}").unwrap();
        assert!(inspect_mlx_directory(&dir).is_err());
        std::fs::write(dir.join("model.safetensors"), "test").unwrap();
        assert_eq!(inspect_mlx_directory(&dir).unwrap().1, Some(8192));
        std::fs::write(
            dir.join("model.safetensors.index.json"),
            r#"{"weight_map":{"weight":"missing.safetensors"}}"#,
        )
        .unwrap();
        assert!(inspect_mlx_directory(&dir)
            .unwrap_err()
            .contains("missing.safetensors"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn accel(settings: &ModelLoadSettings, help: &str, draft: Option<&str>) -> Result<Vec<String>, String> {
        let dir = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-accel"));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("llama-server");
        std::fs::write(&exe, format!("#!/bin/sh\ncat <<'HELP'\n{help}\nHELP\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut args = Vec::new();
        let result = acceleration_args(&exe, Some(settings), draft, &mut args).map(|_| args);
        std::fs::remove_dir_all(dir).unwrap();
        result
    }

    fn base_settings() -> ModelLoadSettings {
        serde_json::from_value(json!({
            "temperature": 0.8, "limit_response_length": false, "max_tokens": null,
            "context_overflow": "truncate_middle", "stop_strings": [], "top_k": 40,
            "repeat_penalty_enabled": false, "repeat_penalty": null,
            "presence_penalty_enabled": false, "presence_penalty": null,
            "top_p_enabled": false, "top_p": null, "min_p_enabled": false, "min_p": null
        }))
        .unwrap()
    }

    #[test]
    fn old_saved_settings_keep_cache_reuse_256() {
        let settings = base_settings();
        assert_eq!(settings.cache_reuse, Some(256));
        let mut args = Vec::new();
        acceleration_args(Path::new("/nonexistent"), None, None, &mut args).unwrap();
        assert_eq!(args, ["--cache-reuse", "256"]);
    }

    #[cfg(unix)]
    #[test]
    fn acceleration_flags_follow_the_llama_server_version() {
        let mut s = base_settings();
        s.flash_attention = Some("on".into());
        s.cache_type_k = Some("q8_0".into());
        s.cache_type_v = Some("q8_0".into());
        s.cache_reuse = None;
        s.draft_max = Some(16);
        s.cache_ram_mib = Some(0);
        let new_help = "-fa, --flash-attn [on|off|auto]\n--cache-ram N\n--spec-draft-n-max N\n--spec-type none,draft-simple";
        let args = accel(&s, new_help, Some("/m/draft.gguf")).unwrap();
        assert_eq!(args.join(" "), "--flash-attn on --cache-type-k q8_0 --cache-type-v q8_0 --cache-ram 0 --model-draft /m/draft.gguf --spec-type draft-simple --spec-draft-n-max 16");

        // Older builds: -fa is a switch, --draft-max, no --cache-ram / --spec-type.
        let old_help = "-fa, --flash-attn  enable Flash Attention\n--draft-max N";
        let args = accel(&s, old_help, Some("/m/draft.gguf")).unwrap();
        assert_eq!(args.join(" "), "--flash-attn --cache-type-k q8_0 --cache-type-v q8_0 --model-draft /m/draft.gguf --draft-max 16");
    }

    #[test]
    fn memory_flags_follow_the_llama_server_version() {
        let mut s = base_settings();
        assert!(memory_args(&s, true, || panic!("help is not needed")).unwrap().is_empty());
        s.prompt_batch_size = Some(256);
        s.n_gpu_layers = Some(0);
        s.kv_on_cpu = true;
        s.draft_cache_type = Some("q8_0".into());
        assert_eq!(memory_args(&s, false, || panic!("help is not needed")).unwrap().join(" "), "--ubatch-size 256 --n-gpu-layers 0 --no-kv-offload");
        assert!(memory_args(&s, true, String::new).unwrap().join(" ").ends_with("--cache-type-k-draft q8_0 --cache-type-v-draft q8_0"));

        let mut s = base_settings();
        s.prompt_batch_size = Some(4096);
        s.load_mode = Some("mmap".into());
        s.lazy_tensors = true;
        s.ctx_checkpoints = Some(0);
        s.n_cpu_moe = Some(4);
        s.sleep_idle_secs = Some(300);
        let help = "--load-mode MODE --lazy-mode MODE --ctx-checkpoints N --n-cpu-moe N --sleep-idle-seconds N";
        assert_eq!(memory_args(&s, false, || help.into()).unwrap().join(" "),
            "--batch-size 4096 --ubatch-size 4096 --load-mode mmap --lazy-mode on --ctx-checkpoints 0 --n-cpu-moe 4 --sleep-idle-seconds 300");
        assert!(memory_args(&s, false, || "--mlock --no-mmap".into()).unwrap_err().contains("--lazy-mode"));
        s.load_mode = Some("none".into());
        assert!(memory_args(&s, false, || help.into()).is_err());

        let mut s = base_settings();
        s.load_mode = Some("none".into());
        assert_eq!(memory_args(&s, false, || "--mlock --no-mmap".into()).unwrap(), ["--no-mmap"]);
        s.load_mode = Some("bogus".into());
        assert!(memory_args(&s, false, || help.into()).is_err());
    }

    #[test]
    fn mlx_memory_flags() {
        let mut s = base_settings();
        s.cache_ram_mib = Some(-1);
        assert!(mlx_memory_args(&s, || panic!("help is not needed")).unwrap().is_empty());
        s.kv_bits = Some(4);
        s.prompt_cache_count = Some(2);
        s.cache_ram_mib = Some(1024);
        s.prompt_batch_size = Some(512);
        let help = "--kv-bits --quantized-kv-start --prompt-cache-size --prompt-cache-bytes --prefill-step-size";
        assert_eq!(mlx_memory_args(&s, || help.into()).unwrap().join(" "),
            "--kv-bits 4 --quantized-kv-start 0 --prompt-cache-size 2 --prompt-cache-bytes 1073741824 --prefill-step-size 512");
        assert!(mlx_memory_args(&s, || "--prompt-cache-size".into()).unwrap_err().contains("--kv-bits"));
        s.kv_bits = Some(5);
        assert!(mlx_memory_args(&s, || help.into()).is_err());
    }

    #[test]
    fn quantized_v_cache_without_flash_attention_is_rejected() {
        let mut s = base_settings();
        s.flash_attention = Some("off".into());
        s.cache_type_v = Some("q4_0".into());
        let mut args = Vec::new();
        assert!(acceleration_args(Path::new("/nonexistent"), Some(&s), None, &mut args).is_err());
        s.cache_type_v = Some("bogus".into());
        s.flash_attention = None;
        assert!(acceleration_args(Path::new("/nonexistent"), Some(&s), None, &mut args).is_err());
    }
}
