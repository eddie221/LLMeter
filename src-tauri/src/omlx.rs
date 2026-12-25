//! oMLX, the engine for MLX chat models: one `omlx serve` process per loaded model.
//!
//! oMLX is a multi-model server configured by files in its base folder. LLMeter gives every
//! loaded model a base folder of its own, writes the files before each start, and pins the
//! one model in it, so that `/health` turns ready once the model is in memory. Finished
//! prompts are kept as cache blocks in that folder, so a chat resumes after a reload too.

use crate::types::{ModelLoadSettings, ModelRecord, MLX_KV_BITS};
use serde_json::json;
use std::path::{Path, PathBuf};

/// Disk space for the prompt cache of one model when the load settings name none.
pub const DEFAULT_SSD_CACHE_GB: u32 = 20;
/// The file formats of the release pinned in `python/setup_mlx.py`.
const SETTINGS_VERSION: &str = "1.0";
const MODEL_SETTINGS_VERSION: u32 = 4;

/// oMLX names a model after its folder, and recognises some model families by that name.
pub fn model_id(model: &ModelRecord) -> String {
    Path::new(&model.path).file_name().map_or_else(|| model.name.clone(), |n| n.to_string_lossy().into_owned())
}

/// The base folder of one loaded model (`runtime_name` tells copies of a model apart).
pub fn base_dir(root: &Path, runtime_name: &str) -> PathBuf {
    let safe: String = runtime_name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    root.join(safe.trim_start_matches('.'))
}

/// `python -c` rather than `-m`: this is what oMLX's own `omlx` command runs.
pub fn serve_args(base: &Path, port: u16) -> Vec<String> {
    vec![
        "-c".into(),
        "from omlx.cli import main; main()".into(),
        "serve".into(),
        "--base-path".into(),
        base.to_string_lossy().into_owned(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
    ]
}

/// Writes the settings of one load and links the model into the base folder.
pub fn write_config(base: &Path, model: &ModelRecord, context_length: Option<u32>, settings: Option<&ModelLoadSettings>, slots: usize) -> Result<(), String> {
    let kv_bits = settings.and_then(|s| s.kv_bits);
    if let Some(bits) = kv_bits.filter(|bits| !MLX_KV_BITS.contains(bits)) {
        return Err(format!("Unsupported KV cache quantization: {bits} bits. Use 8, 6, 4, 3 or 2."));
    }
    let fail = |what: &str, e: std::io::Error| format!("Could not prepare oMLX ({what}): {e}");
    let models = base.join("models");
    if models.exists() {
        // Only links made here; never follows them into the model's own folder.
        for entry in std::fs::read_dir(&models).map_err(|e| fail("models", e))?.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_symlink()) {
                std::fs::remove_file(entry.path()).map_err(|e| fail("models", e))?;
            }
        }
    }
    std::fs::create_dir_all(&models).map_err(|e| fail("models", e))?;
    let id = model_id(model);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&model.path, models.join(&id)).map_err(|e| fail("model link", e))?;

    let ram_cache_mib = settings.and_then(|s| s.cache_ram_mib).unwrap_or(0).max(0);
    let ssd_cache_gb = settings.and_then(|s| s.ssd_cache_gb).unwrap_or(DEFAULT_SSD_CACHE_GB).max(1);
    let global = json!({
        "version": SETTINGS_VERSION,
        // Browsers must not reach it; LLMeter is its only client.
        "server": { "host": "127.0.0.1", "cors_origins": [] },
        "model": { "model_dirs": [models] },
        "scheduler": { "max_concurrent_requests": slots },
        "cache": {
            "enabled": true,
            "ssd_cache_dir": base.join("cache"),
            "ssd_cache_max_size": format!("{ssd_cache_gb}GB"),
            "hot_cache_max_size": if ram_cache_mib > 0 { format!("{ram_cache_mib}MB") } else { "0".into() },
        },
        "auth": { "allow_unauthenticated_inference": true },
        "huggingface": { "hf_cache_enabled": false },
        "logging": { "save_to_disk": false },
    });
    let mut own = json!({
        "is_pinned": true,
        "is_default": true,
        "turboquant_kv_enabled": kv_bits.is_some(),
        "qwen4_ple_ssd_offload": settings.is_some_and(|s| s.ple_on_ssd),
    });
    if let Some(bits) = kv_bits {
        own["turboquant_kv_bits"] = json!(bits);
    }
    if let Some(n) = context_length {
        own["max_context_window"] = json!(n);
    }
    let per_model = json!({ "version": MODEL_SETTINGS_VERSION, "models": { id: own } });
    for (file, value) in [("settings.json", global), ("model_settings.json", per_model)] {
        std::fs::write(base.join(file), serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?).map_err(|e| fail(file, e))?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn writes_settings_and_replaces_the_model_link() {
        let root = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-omlx-test"));
        let weights = root.join("Qwen4-test");
        std::fs::create_dir_all(&weights).unwrap();
        std::fs::write(weights.join("config.json"), r#"{"model_type":"qwen4_moe"}"#).unwrap();
        let db = crate::db::Db::new(root.join("t.sqlite"), root.join("store"));
        db.init().unwrap();
        for f in ["tokenizer_config.json", "tokenizer.json", "model.safetensors"] {
            std::fs::write(weights.join(f), "{}").unwrap();
        }
        let model = db.import_model(weights.to_string_lossy().into()).unwrap();
        let base = base_dir(&db.omlx_dir(), "a/../b:2");
        assert_eq!(base.parent().unwrap(), db.omlx_dir());
        let mut s: ModelLoadSettings = serde_json::from_value(json!({
            "temperature": 0.8, "limit_response_length": false, "context_overflow": "", "stop_strings": [], "top_k": 40,
            "repeat_penalty_enabled": false, "presence_penalty_enabled": false, "top_p_enabled": false, "min_p_enabled": false,
        })).unwrap();
        s.kv_bits = Some(4);
        s.ple_on_ssd = true;
        s.cache_ram_mib = Some(256);
        let read = |f: &str| serde_json::from_slice::<serde_json::Value>(&std::fs::read(base.join(f)).unwrap()).unwrap();
        for _ in 0..2 {
            write_config(&base, &model, Some(4096), Some(&s), 3).unwrap();
        }
        let own = &read("model_settings.json")["models"]["Qwen4-test"];
        assert_eq!((&own["max_context_window"], &own["turboquant_kv_bits"], &own["qwen4_ple_ssd_offload"]), (&json!(4096), &json!(4), &json!(true)));
        let global = read("settings.json");
        assert_eq!(global["scheduler"]["max_concurrent_requests"], 3);
        assert_eq!((&global["cache"]["hot_cache_max_size"], &global["cache"]["ssd_cache_max_size"]), (&json!("256MB"), &json!("20GB")));
        assert!(base.join("models/Qwen4-test/config.json").is_file());
        // Loading again must never delete the model itself.
        assert!(weights.join("model.safetensors").is_file());
        s.kv_bits = Some(5);
        assert!(write_config(&base, &model, None, Some(&s), 1).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
