mod auth;
mod backup;
mod chat_service;
mod child_guard;
mod compact;
pub mod cli;
mod db;
mod download;
mod hardware;
mod inference;
mod limits;
mod llama_server;
mod model_info;
mod omlx;
mod model_runtime;
mod mlx_env;
mod reasoning;
mod runtime_backend;
mod server;
mod skills;
mod tls;
mod tray;
mod types;

use crate::db::{Db, SOURCE_DESKTOP};
use crate::model_runtime::ModelRuntime;
use crate::server::ServerManager;
use crate::types::*;
use base64::{engine::general_purpose, Engine as _};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use tauri::{Emitter, Manager, State};

pub struct AppState {
    db: Db,
    runtime: ModelRuntime,
    server: ServerManager,
    app_data_dir: PathBuf,
    database_path: PathBuf,
    session_store_dir: PathBuf,
    hf_cache_dir: PathBuf,
    python_env_dir: PathBuf,
    /// Download IDs that have been requested to cancel.
    cancelled_downloads: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    // Keeps the async log-file writer alive for the lifetime of the app.
    _log_guard: tracing_appender::non_blocking::WorkerGuard,
}

const MAX_CHAT_ATTACHMENT_BYTES: u64 = 2 * 1024 * 1024;

#[derive(serde::Serialize)]
struct ChatAttachmentFile {
    name: String,
    mime: String,
    size: u64,
    kind: String,
    content: String,
}

fn truncate_log(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn require_admin(requester_role: &str) -> Result<(), String> {
    if requester_role == "admin" {
        Ok(())
    } else {
        Err("Admin access required.".into())
    }
}

fn mime_from_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "txt" | "md" | "markdown" | "log" => "text/plain",
        "json" => "application/json",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "jsx" | "ts" | "tsx" => "text/plain",
        "rs" | "py" | "toml" | "yaml" | "yml" | "xml" => "text/plain",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn is_text_like_mime(mime: &str) -> bool {
    mime.starts_with("text/")
        || matches!(
            mime,
            "application/json" | "application/xml" | "image/svg+xml"
        )
}

fn sanitize_model_file_name(file_name: &str) -> Result<String, String> {
    let name = file_name
        .rsplit('/')
        .next()
        .unwrap_or(file_name)
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    if name.is_empty() || name == "." || name == ".." {
        Err("Download file name is invalid.".into())
    } else {
        Ok(name)
    }
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let parsed = reqwest::Url::parse(&url).map_err(|err| format!("Invalid URL: {err}"))?;
    let allowed = (parsed.scheme() == "https" && parsed.host_str() == Some("huggingface.co"))
        || parsed.scheme() == "file";
    if !allowed {
        return Err("Only Hugging Face links and local file paths can be opened from this view.".into());
    }
    #[cfg(target_os = "macos")]
    let status = Command::new("open").arg(parsed.as_str()).status();
    #[cfg(target_os = "windows")]
    let status = Command::new("cmd")
        .args(["/C", "start", "", parsed.as_str()])
        .status();
    #[cfg(all(unix, not(target_os = "macos")))]
    let status = Command::new("xdg-open").arg(parsed.as_str()).status();
    status
        .map_err(|err| format!("Unable to open browser: {err}"))
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err("Unable to open browser.".into())
            }
        })
}

fn unique_download_path(dir: &std::path::Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let source_path = std::path::Path::new(file_name);
    let stem = source_path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("model");
    let extension = source_path.extension().and_then(|value| value.to_str());
    for index in 2.. {
        let next_name = match extension {
            Some(extension) if !extension.is_empty() => format!("{stem}-{index}.{extension}"),
            _ => format!("{stem}-{index}"),
        };
        let next = dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    unreachable!("unbounded model file name search should always return");
}

fn sanitize_storage_id(value: &str, fallback: &str) -> String {
    let sanitized = value
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if sanitized.is_empty() {
        fallback.to_string()
    } else {
        sanitized
    }
}

fn validate_hugging_face_model_id(model_id: &str) -> Result<(), String> {
    let parts = model_id.split('/').collect::<Vec<_>>();
    if parts.len() != 2
        || parts.iter().any(|part| {
            part.is_empty()
                || part == &"."
                || part == &".."
                || !part
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
        })
    {
        return Err("Hugging Face model id must look like author/model-name.".into());
    }
    Ok(())
}

fn validate_hugging_face_repo_file(file_name: &str) -> Result<(), String> {
    let path = std::path::Path::new(file_name);
    if file_name.trim().is_empty()
        || path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(format!("Invalid Hugging Face file path '{file_name}'."));
    }
    let lower = file_name.to_ascii_lowercase();
    let allowed = [
        ".safetensors",
        ".json",
        ".model",
        ".txt",
        ".tiktoken",
        ".spm",
        ".vocab",
        ".merges",
    ];
    if !allowed.iter().any(|suffix| lower.ends_with(suffix)) {
        return Err(format!(
            "Skipping unsupported Hugging Face repo file '{file_name}'."
        ));
    }
    Ok(())
}

fn encode_url_path_segment(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                vec![byte as char]
            } else {
                format!("%{byte:02X}").chars().collect()
            }
        })
        .collect()
}

fn command_exists(command: &str) -> bool {
    Command::new(command)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn find_miniconda_command() -> Option<String> {
    if command_exists("conda") {
        return Some("conda".into());
    }
    let home = std::env::var("HOME").ok().map(PathBuf::from);
    let candidates = home
        .into_iter()
        .flat_map(|home| {
            [
                home.join("miniconda3/bin/conda"),
                home.join("opt/miniconda3/bin/conda"),
                home.join("anaconda3/bin/conda"),
            ]
        })
        .chain([
            PathBuf::from("/opt/homebrew/Caskroom/miniconda/base/bin/conda"),
            PathBuf::from("/usr/local/Caskroom/miniconda/base/bin/conda"),
        ]);
    candidates
        .filter(|candidate| candidate.is_file())
        .map(|candidate| candidate.to_string_lossy().to_string())
        .next()
}

fn python_bin_in_env(env_dir: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        env_dir.join("Scripts").join("python.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        env_dir.join("bin").join("python")
    }
}

fn ensure_converter_python_env(env_dir: &Path) -> Result<PathBuf, String> {
    let python_bin = python_bin_in_env(env_dir);
    if python_bin.is_file() {
        return Ok(python_bin);
    }
    if let Some(parent) = env_dir.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    if let Some(conda) = find_miniconda_command() {
        let status = Command::new(conda)
            .args(["create", "-y", "-p"])
            .arg(env_dir)
            .args(["python=3.11"])
            .status()
            .map_err(|err| format!("Unable to create Miniconda conversion env: {err}"))?;
        if !status.success() {
            return Err("Miniconda was found, but creating the conversion env failed.".into());
        }
    } else {
        let python = if command_exists("python3") {
            "python3"
        } else if command_exists("python") {
            "python"
        } else {
            return Err(
                "No Miniconda/conda or Python executable found for GGUF conversion.".into(),
            );
        };
        let status = Command::new(python)
            .args(["-m", "venv"])
            .arg(env_dir)
            .status()
            .map_err(|err| format!("Unable to create Python venv for conversion: {err}"))?;
        if !status.success() {
            return Err("Python venv creation failed for GGUF conversion.".into());
        }
    }
    if python_bin.is_file() {
        Ok(python_bin)
    } else {
        Err(
            "Python conversion environment was created, but its Python executable was not found."
                .into(),
        )
    }
}

fn ensure_converter_python_requirements(python_bin: &Path, script: &Path) -> Result<(), String> {
    let Some(script_dir) = script.parent() else {
        return Ok(());
    };
    let requirements = script_dir.join("requirements.txt");
    if !requirements.is_file() {
        return Ok(());
    }
    let marker = python_bin
        .parent()
        .and_then(|bin| bin.parent())
        .unwrap_or(script_dir)
        .join(".llmeter-converter-requirements-installed");
    if marker.is_file() {
        return Ok(());
    }
    let status = Command::new(python_bin)
        .args(["-m", "pip", "install", "-r"])
        .arg(&requirements)
        .status()
        .map_err(|err| format!("Unable to install converter Python requirements: {err}"))?;
    if !status.success() {
        return Err("Installing converter Python requirements failed.".into());
    }
    fs::write(marker, "ok").map_err(|err| err.to_string())?;
    Ok(())
}

#[derive(Clone, serde::Serialize)]
struct DownloadProgressPayload {
    download_id: String,
    file_name: String,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    part_index: usize,
    part_total: usize,
    status: String,
}

/// A multi-GB download arrives as roughly a million small network chunks. Emitting one
/// IPC event (and one React re-render) per chunk floods the webview until the app hangs,
/// so progress is reported once per whole percent. When the server sends no total size,
/// it falls back to at most a few events per second.
struct ProgressThrottle {
    last_percent: Option<u64>,
    last: Option<std::time::Instant>,
}

impl ProgressThrottle {
    const INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

    fn new() -> Self {
        Self { last_percent: None, last: None }
    }

    fn ready(&mut self, downloaded: u64, total: Option<u64>) -> bool {
        if let Some(total) = total.filter(|total| *total > 0) {
            let percent = (downloaded.min(total) as u128 * 100 / total as u128) as u64;
            if self.last_percent.is_some_and(|last| percent <= last) {
                return false;
            }
            self.last_percent = Some(percent);
            return true;
        }
        let now = std::time::Instant::now();
        match self.last {
            Some(last) if now.duration_since(last) < Self::INTERVAL => false,
            _ => {
                self.last = Some(now);
                true
            }
        }
    }
}

/// Buffer disk writes so each network chunk does not become its own write syscall.
const DOWNLOAD_BUFFER_BYTES: usize = 8 * 1024 * 1024;

fn create_download_file(path: &Path) -> std::io::Result<std::io::BufWriter<fs::File>> {
    Ok(std::io::BufWriter::with_capacity(DOWNLOAD_BUFFER_BYTES, fs::File::create(path)?))
}

fn legacy_user_session_dir(state: &AppState, user_id: i64) -> PathBuf {
    state.session_store_dir.join(format!("user_{user_id}"))
}

fn user_session_dir(state: &AppState, user_id: i64) -> Result<PathBuf, String> {
    let uid = state.db.get_user_uid(user_id)?;
    Ok(state.session_store_dir.join(format!("user_{uid}")))
}

fn migrate_legacy_user_session_dir(state: &AppState, user_id: i64) -> Result<(), String> {
    let legacy_dir = legacy_user_session_dir(state, user_id);
    let uid_dir = user_session_dir(state, user_id)?;
    if !legacy_dir.is_dir() || legacy_dir == uid_dir {
        return Ok(());
    }
    fs::create_dir_all(&uid_dir).map_err(|err| err.to_string())?;
    for entry in fs::read_dir(&legacy_dir).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        let target = uid_dir.join(entry.file_name());
        if !target.exists() {
            fs::rename(entry.path(), target).map_err(|err| err.to_string())?;
        }
    }
    let _ = fs::remove_dir(&legacy_dir);
    Ok(())
}

fn group_dir(state: &AppState, user_id: i64, group_id: &str) -> Result<PathBuf, String> {
    migrate_legacy_user_session_dir(state, user_id)?;
    let user_dir = user_session_dir(state, user_id)?;
    if group_id.trim().is_empty() {
        Ok(user_dir)
    } else {
        Ok(user_dir.join(sanitize_storage_id(group_id, "group")))
    }
}

fn chat_session_file_path(
    state: &AppState,
    user_id: i64,
    group_id: &str,
    session_id: &str,
) -> Result<PathBuf, String> {
    Ok(group_dir(state, user_id, group_id)?.join(format!(
        "{}.json",
        sanitize_storage_id(session_id, "session")
    )))
}

fn migrate_legacy_ungrouped_sessions(state: &AppState, user_id: i64) -> Result<(), String> {
    migrate_legacy_user_session_dir(state, user_id)?;
    let user_dir = user_session_dir(state, user_id)?;
    let legacy_dir = user_dir.join("_ungrouped");
    if !legacy_dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(&user_dir).map_err(|err| err.to_string())?;
    for entry in fs::read_dir(&legacy_dir).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        if !entry.file_type().map_err(|err| err.to_string())?.is_file() {
            continue;
        }
        let target = user_dir.join(entry.file_name());
        if !target.exists() {
            fs::rename(entry.path(), target).map_err(|err| err.to_string())?;
        }
    }
    let _ = fs::remove_dir(&legacy_dir);
    Ok(())
}

fn write_group_metadata(dir: &std::path::Path, group: &ChatGroupRecord) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    let json = serde_json::to_string_pretty(group).map_err(|err| err.to_string())?;
    fs::write(dir.join("group.json"), json).map_err(|err| err.to_string())
}

#[tauri::command]
#[tracing::instrument(skip_all)]
fn get_setup_state(state: State<'_, AppState>) -> Result<SetupState, String> {
    Ok(SetupState {
        needs_setup: state.db.needs_setup()?,
    })
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(username = %input.username))]
fn setup_admin(
    state: State<'_, AppState>,
    input: SetupAdminRequest,
) -> Result<UserAccount, String> {
    tracing::info!("admin account created");
    state.db.setup_admin(input)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(username = %input.username))]
fn login(state: State<'_, AppState>, input: LoginRequest) -> Result<LoginResult, String> {
    tracing::info!("login attempt");
    let result = LoginResult {
        user: state.db.login(input)?,
        api_key: None,
    };
    tracing::info!(role = %result.user.role, "login success");
    Ok(result)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(username = %input.username), err)]
fn change_password(state: State<'_, AppState>, input: ChangePasswordRequest) -> Result<UserAccount, String> {
    state.db.change_password(input, SOURCE_DESKTOP)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(username = %input.username), err)]
fn reset_password_with_recovery_code(
    state: State<'_, AppState>,
    input: RecoveryResetRequest,
) -> Result<RecoveryResetResult, String> {
    state.db.reset_password_with_recovery_code(input, SOURCE_DESKTOP)
}

/// Desktop only (no `/web` route): someone at the computer that runs LLMeter can set a new
/// admin password without the old one.
#[tauri::command]
#[tracing::instrument(skip_all, fields(username = %input.username), err)]
fn reset_password_on_this_computer(
    state: State<'_, AppState>,
    input: LocalResetRequest,
) -> Result<UserAccount, String> {
    state.db.reset_admin_password_locally(input)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id, requester_user_id), err)]
fn admin_reset_password(
    state: State<'_, AppState>,
    user_id: i64,
    requester_user_id: i64,
    requester_role: String,
) -> Result<TemporaryPassword, String> {
    require_admin(&requester_role)?;
    let actor = state.db.get_user(requester_user_id)?.username;
    state.db.issue_temporary_password(user_id, &actor, SOURCE_DESKTOP)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id), err)]
fn generate_recovery_codes(
    state: State<'_, AppState>,
    user_id: i64,
    password: String,
) -> Result<Vec<String>, String> {
    state.db.verify_user_password(user_id, &password)?;
    state.db.generate_recovery_codes(user_id, SOURCE_DESKTOP)
}

#[tauri::command]
fn recovery_code_status(state: State<'_, AppState>, user_id: i64) -> Result<RecoveryCodeStatus, String> {
    state.db.recovery_code_status(user_id)
}

#[tauri::command]
fn list_auth_events(state: State<'_, AppState>, requester_role: String) -> Result<Vec<AuthEventRecord>, String> {
    require_admin(&requester_role)?;
    state.db.list_auth_events(500)
}

#[tauri::command]
#[tracing::instrument(fields(path = %path), err)]
fn read_chat_attachment(path: String) -> Result<ChatAttachmentFile, String> {
    let path = PathBuf::from(path);
    let metadata = fs::metadata(&path)
        .map_err(|err| format!("Unable to read dropped file metadata: {err}"))?;
    if !metadata.is_file() {
        return Err("Only regular files can be attached to chat.".into());
    }
    if metadata.len() > MAX_CHAT_ATTACHMENT_BYTES {
        return Err(format!(
            "{} is too large. Max upload size is 2 MB per file.",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Dropped file")
        ));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("attachment")
        .to_string();
    let mime = mime_from_path(&path).to_string();
    let kind = if mime.starts_with("image/") {
        "image"
    } else if is_text_like_mime(&mime) {
        "text"
    } else {
        "binary"
    };
    let content = if kind == "text" {
        fs::read_to_string(&path).map_err(|err| {
            format!("Unable to read {name} as text. Try a plain text file or image: {err}")
        })?
    } else {
        let bytes = fs::read(&path).map_err(|err| format!("Unable to read dropped file: {err}"))?;
        format!(
            "data:{};base64,{}",
            mime,
            general_purpose::STANDARD.encode(bytes)
        )
    };
    Ok(ChatAttachmentFile {
        name,
        mime,
        size: metadata.len(),
        kind: kind.into(),
        content,
    })
}

#[tauri::command]
fn scan_model_store(state: State<'_, AppState>) -> Result<(), String> {
    state.db.scan_model_store()
}

#[tauri::command]
async fn list_models(state: State<'_, AppState>) -> Result<Vec<ModelRecord>, String> {
    let loaded_ids = state.runtime.loaded_model_ids().await;
    let mut models = state.db.list_models()?;
    for model in &mut models {
        if loaded_ids.contains(&model.id) {
            model.status = "loaded".into();
        }
        model.domain = Some(model_runtime::model_domain(model).into());
    }
    Ok(models)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(path = %path), err)]
fn import_model(state: State<'_, AppState>, path: String) -> Result<ModelRecord, String> {
    tracing::info!("import_model called");
    state.db.import_model(path)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(model_id), err)]
async fn delete_model(
    state: State<'_, AppState>,
    model_id: i64,
    requester_role: String,
) -> Result<(), String> {
    require_admin(&requester_role)?;
    tracing::info!("delete_model called");
    state.runtime.eject_model_id(model_id).await?;
    let model = state.db.get_model_by_id(model_id)?;
    state.db.delete_model(model_id)?;
    // Its prompt cache on disk holds conversations; it goes with the model.
    if let Some(model) = model.filter(|m| m.format == "mlx") {
        let _ = std::fs::remove_dir_all(omlx::base_dir(&state.db.omlx_dir(), &model.name));
    }
    Ok(())
}

struct HfRepoMeta {
    pipeline_tag: Option<String>,
    mmproj_filename: Option<String>,
}

async fn fetch_hf_repo_meta(client: &reqwest::Client, repo_id: &str) -> HfRepoMeta {
    let url = format!("https://huggingface.co/api/models/{repo_id}");
    let Ok(response) = client.get(&url).send().await else {
        return HfRepoMeta {
            pipeline_tag: None,
            mmproj_filename: None,
        };
    };
    if !response.status().is_success() {
        return HfRepoMeta {
            pipeline_tag: None,
            mmproj_filename: None,
        };
    }
    let Ok(json) = response.json::<serde_json::Value>().await else {
        return HfRepoMeta {
            pipeline_tag: None,
            mmproj_filename: None,
        };
    };
    let pipeline_tag = json
        .get("pipeline_tag")
        .and_then(|v| v.as_str())
        .map(String::from);
    let mmproj_filename = json
        .get("siblings")
        .and_then(|v| v.as_array())
        .and_then(|siblings| {
            siblings
                .iter()
                .filter_map(|s| s.get("rfilename")?.as_str())
                .find(|name| {
                    let lower = name.to_ascii_lowercase();
                    lower.contains("mmproj") && lower.ends_with(".gguf")
                })
                .map(String::from)
        });
    HfRepoMeta {
        pipeline_tag,
        mmproj_filename,
    }
}

async fn fetch_hf_pipeline_tag(client: &reqwest::Client, repo_id: &str) -> Option<String> {
    fetch_hf_repo_meta(client, repo_id).await.pipeline_tag
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(model_id, mmproj_path = ?mmproj_path), err)]
fn set_model_mmproj_path(
    state: State<'_, AppState>,
    model_id: i64,
    mmproj_path: Option<String>,
    requester_role: String,
) -> Result<ModelRecord, String> {
    require_admin(&requester_role)?;
    tracing::info!("set_model_mmproj_path called");
    if let Some(path) = &mmproj_path {
        if !path.trim().is_empty() && !std::path::Path::new(path).is_file() {
            return Err(format!("mmproj file not found: {path}"));
        }
    }
    state
        .db
        .set_mmproj_path(model_id, mmproj_path.filter(|p| !p.trim().is_empty()))
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(model_id), err)]
async fn refresh_model_type(
    state: State<'_, AppState>,
    model_id: i64,
    requester_role: String,
) -> Result<ModelRecord, String> {
    require_admin(&requester_role)?;
    tracing::info!("refresh_model_type called");
    let model = state
        .db
        .get_model_by_id(model_id)?
        .ok_or_else(|| format!("Model {model_id} not found."))?;
    let hf_repo = model
        .hf_repo
        .as_deref()
        .ok_or("This model has no HuggingFace repo recorded.")?;
    let client = reqwest::Client::new();
    let pipeline_tag = fetch_hf_pipeline_tag(&client, hf_repo).await;
    tracing::info!(hf_repo, pipeline_tag = ?pipeline_tag, "model type refreshed");
    state.db.update_model_type(model_id, pipeline_tag)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(file_name = %file_name, part_index, part_total), err)]
async fn download_model(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    url: String,
    file_name: String,
    requester_role: String,
    download_id: String,
    part_index: usize,
    part_total: usize,
    // `false` for every part of a split GGUF but the last; the last registers the first part,
    // which is the file llama-server opens. Absent = register this file.
    register: Option<bool>,
    // The first part's file name when this call finishes a split GGUF.
    primary_file_name: Option<String>,
    // Which projector to fetch with a vision model; absent = the repo's first one.
    mmproj_file: Option<String>,
    // `true` to skip the projector (text-only use, or downloading a drafter).
    skip_mmproj: Option<bool>,
) -> Result<Option<ModelRecord>, String> {
    require_admin(&requester_role)?;
    tracing::info!("download_model started");
    let register = register.unwrap_or(true);
    let parsed = reqwest::Url::parse(&url).map_err(|err| format!("Invalid download URL: {err}"))?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("huggingface.co") {
        return Err("Only HTTPS downloads from huggingface.co are supported.".into());
    }
    let safe_name = sanitize_model_file_name(&file_name)?;
    if !safe_name.to_ascii_lowercase().ends_with(".gguf") {
        return Err("Only GGUF model downloads are supported.".into());
    }

    // Extract owner/repo from https://huggingface.co/{owner}/{repo}/resolve/...
    let hf_repo = {
        let segments: Vec<&str> = parsed
            .path_segments()
            .map(|s| s.collect())
            .unwrap_or_default();
        if segments.len() >= 2 {
            Some(format!("{}/{}", segments[0], segments[1]))
        } else {
            None
        }
    };

    // Store in a per-repo subfolder when the HF repo is known.
    let model_dir = if let Some(repo) = &hf_repo {
        let mut p = state.db.model_store_dir();
        for segment in repo.split('/') {
            p = p.join(segment);
        }
        p
    } else {
        state.db.model_store_dir()
    };
    fs::create_dir_all(&model_dir).map_err(|err| err.to_string())?;
    let destination = unique_download_path(&model_dir, &safe_name);
    let partial = destination.with_extension("gguf.part");

    let client = reqwest::Client::new();
    let meta = if let Some(repo) = &hf_repo {
        fetch_hf_repo_meta(&client, repo).await
    } else {
        HfRepoMeta {
            pipeline_tag: None,
            mmproj_filename: None,
        }
    };
    let pipeline_tag = meta.pipeline_tag;
    // Projectors are fetched once, with the call that registers the model.
    let mmproj_hf_filename = if !register || skip_mmproj.unwrap_or(false) {
        None
    } else {
        mmproj_file.filter(|name| !name.is_empty()).or(meta.mmproj_filename)
    };

    let mut response = client
        .get(parsed)
        .send()
        .await
        .map_err(|err| format!("Unable to start model download: {err}"))?;
    if !response.status().is_success() {
        let _ = fs::remove_file(&partial);
        return Err(format!(
            "Model download failed with HTTP {}",
            response.status()
        ));
    }

    let total_bytes = response.content_length();
    let mut downloaded_bytes = 0_u64;
    let emit_progress =
        |status: &str, downloaded_bytes: u64, total_bytes: Option<u64>| -> Result<(), String> {
            app.emit(
                "model-download-progress",
                DownloadProgressPayload {
                    download_id: download_id.clone(),
                    file_name: safe_name.clone(),
                    downloaded_bytes,
                    total_bytes,
                    part_index,
                    part_total,
                    status: status.to_string(),
                },
            )
            .map_err(|err| err.to_string())
        };
    let _ = emit_progress("downloading", downloaded_bytes, total_bytes);

    let mut file = create_download_file(&partial)
        .map_err(|err| format!("Unable to create download file: {err}"))?;
    let mut throttle = ProgressThrottle::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| format!("Model download interrupted: {err}"))?
    {
        // Check for user-requested cancellation on every chunk.
        if state.cancelled_downloads.lock().unwrap().remove(&download_id) {
            drop(file);
            let _ = fs::remove_file(&partial);
            let _ = emit_progress("cancelled", downloaded_bytes, total_bytes);
            return Err("Download cancelled.".into());
        }
        file.write_all(&chunk)
            .map_err(|err| format!("Unable to write model download: {err}"))?;
        downloaded_bytes += chunk.len() as u64;
        if throttle.ready(downloaded_bytes, total_bytes) {
            let _ = emit_progress("downloading", downloaded_bytes, total_bytes);
        }
    }
    file.flush()
        .map_err(|err| format!("Unable to finalize model download: {err}"))?;
    drop(file);
    fs::rename(&partial, &destination)
        .map_err(|err| format!("Unable to move downloaded model into place: {err}"))?;
    let _ = emit_progress("finalizing", downloaded_bytes, total_bytes);

    // Download mmproj projector for vision models if present in the same HF repo.
    let mmproj_stored_path: Option<String> =
        if let (Some(repo), Some(mmproj_file)) = (&hf_repo, &mmproj_hf_filename) {
            let safe_mmproj =
                sanitize_model_file_name(mmproj_file).unwrap_or_else(|_| "mmproj.gguf".into());

            // Skip download if mmproj already exists in the model subfolder.
            let existing_mmproj = fs::read_dir(&model_dir).ok().and_then(|entries| {
                entries.filter_map(|e| e.ok()).find(|e| {
                    let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                    n.contains("mmproj") && n.ends_with(".gguf")
                })
            });
            if let Some(existing) = existing_mmproj {
                tracing::info!("mmproj already exists at {:?}, skipping download", existing.path());
                Some(existing.path().to_string_lossy().to_string())
            } else {

            let mmproj_url = format!("https://huggingface.co/{repo}/resolve/main/{mmproj_file}");
            let mmproj_dest = unique_download_path(&model_dir, &safe_mmproj);
            let mmproj_partial = mmproj_dest.with_extension("gguf.part");
            let emit_mmproj = |status: &str, dl: u64, total: Option<u64>| -> Result<(), String> {
                app.emit(
                    "model-download-progress",
                    DownloadProgressPayload {
                        download_id: format!("{download_id}_mmproj"),
                        file_name: safe_mmproj.clone(),
                        downloaded_bytes: dl,
                        total_bytes: total,
                        part_index: 0,
                        part_total: 1,
                        status: status.to_string(),
                    },
                )
                .map_err(|err| err.to_string())
            };
            match client.get(&mmproj_url).send().await {
                Ok(mut mmproj_resp) if mmproj_resp.status().is_success() => {
                    let mmproj_total = mmproj_resp.content_length();
                    let _ = emit_mmproj("downloading", 0, mmproj_total);
                    match fs::File::create(&mmproj_partial) {
                        Ok(f) => {
                            let mut f = std::io::BufWriter::with_capacity(DOWNLOAD_BUFFER_BYTES, f);
                            let mut throttle = ProgressThrottle::new();
                            let mut dl: u64 = 0;
                            let mut ok = true;
                            while let Ok(Some(chunk)) = mmproj_resp.chunk().await {
                                if f.write_all(&chunk).is_err() {
                                    ok = false;
                                    break;
                                }
                                dl += chunk.len() as u64;
                                if throttle.ready(dl, mmproj_total) {
                                    let _ = emit_mmproj("downloading", dl, mmproj_total);
                                }
                            }
                            ok = ok && f.flush().is_ok();
                            drop(f);
                            if ok && fs::rename(&mmproj_partial, &mmproj_dest).is_ok() {
                                let _ = emit_mmproj("done", dl, mmproj_total);
                                Some(mmproj_dest.to_string_lossy().to_string())
                            } else {
                                let _ = fs::remove_file(&mmproj_partial);
                                None
                            }
                        }
                        Err(_) => None,
                    }
                }
                _ => None,
            }
            } // end else (mmproj not already present)
        } else {
            None
        };

    if !register {
        let _ = emit_progress("done", downloaded_bytes, total_bytes);
        tracing::info!(part_index, part_total, "download_model stored a part");
        return Ok(None);
    }
    let model_path = primary_file_name
        .and_then(|name| sanitize_model_file_name(&name).ok())
        .map(|name| model_dir.join(name))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| destination.clone());
    let record = if let Some(repo) = hf_repo {
        state.db.import_model_from_hf(
            model_path.to_string_lossy().to_string(),
            repo,
            pipeline_tag,
            mmproj_stored_path,
        )?
    } else {
        state
            .db
            .import_model(model_path.to_string_lossy().to_string())?
    };
    let _ = emit_progress("done", downloaded_bytes, total_bytes);
    tracing::info!(model_id = record.id, model_name = %record.name, "download_model completed");
    Ok(Some(record))
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(model_id = %model_id), err)]
async fn download_and_convert_hf_model(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    model_id: String,
    files: Vec<HuggingFaceRepoFileRequest>,
    requester_role: String,
    outtype: Option<String>,
) -> Result<ModelRecord, String> {
    download_hf_snapshot(app, state, model_id, files, requester_role, outtype, false).await
}

#[tauri::command]
async fn download_mlx_model(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    model_id: String,
    files: Vec<HuggingFaceRepoFileRequest>,
    requester_role: String,
) -> Result<ModelRecord, String> {
    download_hf_snapshot(app, state, model_id, files, requester_role, None, true).await
}

async fn download_hf_snapshot(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    model_id: String,
    files: Vec<HuggingFaceRepoFileRequest>,
    requester_role: String,
    outtype: Option<String>,
    mlx: bool,
) -> Result<ModelRecord, String> {
    require_admin(&requester_role)?;
    tracing::info!(
        num_files = files.len(),
        "download_and_convert_hf_model started"
    );
    validate_hugging_face_model_id(&model_id)?;
    let outtype = outtype.unwrap_or_else(|| "q8_0".into());
    if !matches!(outtype.as_str(), "f16" | "bf16" | "f32" | "q8_0") {
        return Err("Supported GGUF conversion output types are f16, bf16, f32, and q8_0.".into());
    }
    let script = if mlx {
        None
    } else {
        let script = state.db.get_settings()?.hf_convert_script_path
            .filter(|value| !value.trim().is_empty())
            .ok_or("Set the llama.cpp convert_hf_to_gguf.py path in Server Settings first.")?;
        if !Path::new(&script).is_file() {
            return Err(format!("Converter script '{script}' was not found."));
        }
        Some(script)
    };
    if files.is_empty() { return Err("No model files were selected.".into()); }
    for file in &files { validate_hugging_face_repo_file(&file.name)?; }

    // A fresh MLX snapshot avoids overwriting weights of a currently loaded model.
    let repo_dir = if mlx {
        state.hf_cache_dir.join("mlx").join(auth::generate_secret("snapshot-"))
            .join(model_id.split('/').last().unwrap_or("model"))
    } else {
        state.hf_cache_dir.join(sanitize_storage_id(&model_id.replace('/', "-"), "hf-model"))
    };
    fs::create_dir_all(&repo_dir).map_err(|err| err.to_string())?;
    let client = reqwest::Client::new();
    let pipeline_tag = fetch_hf_pipeline_tag(&client, &model_id).await;
    let download_id = format!("{}:{model_id}", if mlx { "mlx" } else { "convert" });
    if mlx { state.cancelled_downloads.lock().unwrap().remove(&download_id); }
    let check_cancelled = || -> Result<(), String> {
        if mlx && state.cancelled_downloads.lock().unwrap().remove(&download_id) {
            return Err("MLX download cancelled.".into());
        }
        Ok(())
    };
    let file_total = files.len();
    for (index, repo_file) in files.iter().enumerate() {
        check_cancelled()?;
        validate_hugging_face_repo_file(&repo_file.name)?;
        let relative_path = std::path::Path::new(&repo_file.name);
        let destination = repo_dir.join(relative_path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let encoded_file = repo_file
            .name
            .split('/')
            .map(encode_url_path_segment)
            .collect::<Vec<_>>()
            .join("/");
        let url = format!("https://huggingface.co/{model_id}/resolve/main/{encoded_file}");
        let parsed =
            reqwest::Url::parse(&url).map_err(|err| format!("Invalid download URL: {err}"))?;
        let mut response = client
            .get(parsed)
            .send()
            .await
            .map_err(|err| format!("Unable to start Hugging Face download: {err}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "Download failed for '{}' with HTTP {}.",
                repo_file.name,
                response.status()
            ));
        }
        let total_bytes = response.content_length().or(repo_file.size);
        let mut downloaded_bytes = 0_u64;
        let emit_progress = |status: &str, downloaded_bytes: u64, total_bytes: Option<u64>| {
            let _ = app.emit(
                "model-download-progress",
                DownloadProgressPayload {
                    download_id: download_id.clone(),
                    file_name: repo_file.name.clone(),
                    downloaded_bytes,
                    total_bytes,
                    part_index: index + 1,
                    part_total: file_total,
                    status: status.to_string(),
                },
            );
        };
        emit_progress("downloading", downloaded_bytes, total_bytes);
        let partial = destination.with_extension("download.part");
        let mut file = create_download_file(&partial)
            .map_err(|err| format!("Unable to create download file: {err}"))?;
        let mut throttle = ProgressThrottle::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|err| format!("Hugging Face download interrupted: {err}"))?
        {
            if let Err(error) = check_cancelled() {
                drop(file);
                let _ = fs::remove_file(&partial);
                emit_progress("cancelled", downloaded_bytes, total_bytes);
                return Err(error);
            }
            file.write_all(&chunk)
                .map_err(|err| format!("Unable to write Hugging Face file: {err}"))?;
            downloaded_bytes += chunk.len() as u64;
            if throttle.ready(downloaded_bytes, total_bytes) {
                emit_progress("downloading", downloaded_bytes, total_bytes);
            }
        }
        file.flush()
            .map_err(|err| format!("Unable to finalize Hugging Face file: {err}"))?;
        drop(file);
        fs::rename(&partial, &destination)
            .map_err(|err| format!("Unable to move Hugging Face file into place: {err}"))?;
    }

    if mlx {
        check_cancelled()?;
        let record = state.db.import_mlx_from_hf(&repo_dir, &model_id)?;
        let _ = app.emit("model-download-progress", DownloadProgressPayload {
            download_id, file_name: model_id, downloaded_bytes: 1, total_bytes: Some(1),
            part_index: file_total, part_total: file_total, status: "done".into(),
        });
        return Ok(record);
    }
    let script = script.ok_or("Missing GGUF converter script.")?;

    let safe_name = sanitize_model_file_name(&format!(
        "{}-{outtype}.gguf",
        model_id.split('/').last().unwrap_or("model")
    ))?;
    let destination = unique_download_path(&state.db.model_store_dir(), &safe_name);
    let _ = app.emit(
        "model-download-progress",
        DownloadProgressPayload {
            download_id: download_id.clone(),
            file_name: safe_name.clone(),
            downloaded_bytes: 0,
            total_bytes: None,
            part_index: file_total,
            part_total: file_total,
            status: "converting".into(),
        },
    );
    let python_bin = ensure_converter_python_env(&state.python_env_dir)?;
    ensure_converter_python_requirements(&python_bin, Path::new(&script))?;
    // Quitting stops the converter, so write to a name the model store scan ignores and
    // rename once the file is complete.
    let partial = destination.with_extension("gguf.part");
    let converter = Command::new(python_bin)
        .arg(&script)
        .arg(&repo_dir)
        .arg("--outfile")
        .arg(&partial)
        .arg("--outtype")
        .arg(&outtype)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| format!("Unable to start GGUF converter: {err}"))?;
    let guard = child_guard::ChildGuard::new(Some(converter.id()));
    let output = converter
        .wait_with_output()
        .map_err(|err| format!("GGUF converter failed: {err}"))?;
    drop(guard);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let _ = fs::remove_file(&partial);
        return Err(format!(
            "GGUF conversion failed. {}\n{}",
            stderr.trim(),
            stdout.trim()
        ));
    }
    fs::rename(&partial, &destination)
        .map_err(|err| format!("Unable to save the converted GGUF: {err}"))?;
    let record = state.db.import_model_from_hf(
        destination.to_string_lossy().to_string(),
        model_id,
        pipeline_tag,
        None,
    )?;
    let _ = app.emit(
        "model-download-progress",
        DownloadProgressPayload {
            download_id,
            file_name: safe_name,
            downloaded_bytes: 1,
            total_bytes: Some(1),
            part_index: file_total,
            part_total: file_total,
            status: "done".into(),
        },
    );
    Ok(record)
}

#[tauri::command]
#[tracing::instrument(skip_all)]
fn get_model_store_dir(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.db.model_store_dir().to_string_lossy().to_string())
}

#[tauri::command]
#[tracing::instrument(skip_all)]
fn get_app_storage_dirs(
    state: State<'_, AppState>,
    requester_role: String,
) -> Result<AppStorageDirs, String> {
    require_admin(&requester_role)?;
    fs::create_dir_all(&state.session_store_dir).map_err(|err| err.to_string())?;
    Ok(AppStorageDirs {
        app_data_dir: state.app_data_dir.to_string_lossy().to_string(),
        database_path: state.database_path.to_string_lossy().to_string(),
        model_store_dir: state.db.model_store_dir().to_string_lossy().to_string(),
        session_store_dir: state.session_store_dir.to_string_lossy().to_string(),
        hf_cache_dir: state.hf_cache_dir.to_string_lossy().to_string(),
        log_dir: state.app_data_dir.join("logs").to_string_lossy().to_string(),
        ca_cert_path: tls::ca_cert_path(&state.db.tls_dir()).to_string_lossy().to_string(),
    })
}

/// The folder the page asked for, or the default one.
fn backup_dir(db: &Db, folder: Option<String>) -> PathBuf {
    folder.filter(|folder| !folder.trim().is_empty()).map_or_else(|| backup::default_dir(db), PathBuf::from)
}

#[tauri::command]
fn list_backups(state: State<'_, AppState>, folder: Option<String>, requester_role: String) -> Result<BackupList, String> {
    require_admin(&requester_role)?;
    Ok(BackupList {
        default_folder: backup::default_dir(&state.db).to_string_lossy().into(),
        backups: backup::list(&backup_dir(&state.db, folder))?,
    })
}

#[tauri::command]
#[tracing::instrument(skip_all, err)]
async fn create_backup(state: State<'_, AppState>, folder: Option<String>, requester_role: String) -> Result<BackupRecord, String> {
    require_admin(&requester_role)?;
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || backup::create(&db, &backup_dir(&db, folder))).await.map_err(|err| err.to_string())?
}

/// Replaces all data with a backup's and restarts the app.
#[tauri::command]
#[tracing::instrument(skip_all, err)]
async fn restore_backup(app: tauri::AppHandle, state: State<'_, AppState>, path: String, requester_role: String) -> Result<(), String> {
    require_admin(&requester_role)?;
    if daemon_pid_running(&state.database_path) {
        return Err("The background server is using this data. Run `llmeter server stop` first.".into());
    }
    let db = state.db.clone();
    let saved = tokio::task::spawn_blocking(move || backup::restore(&db, Path::new(&path))).await.map_err(|err| err.to_string())??;
    tracing::info!(replaced_data = %saved.path, "backup restored, restarting");
    app.request_restart();
    Ok(())
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id))]
fn list_chat_groups(
    state: State<'_, AppState>,
    user_id: i64,
) -> Result<Vec<ChatGroupRecord>, String> {
    let user_dir = user_session_dir(&state, user_id)?;
    fs::create_dir_all(&user_dir).map_err(|err| err.to_string())?;
    let mut groups = Vec::new();
    for entry in fs::read_dir(&user_dir).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        if !entry.file_type().map_err(|err| err.to_string())?.is_dir() {
            continue;
        }
        let metadata_path = entry.path().join("group.json");
        if metadata_path.exists() {
            let json = fs::read_to_string(metadata_path).map_err(|err| err.to_string())?;
            if let Ok(group) = serde_json::from_str::<ChatGroupRecord>(&json) {
                groups.push(group);
            }
        }
    }
    groups.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(groups)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id, name = %name), err)]
fn create_chat_group(
    state: State<'_, AppState>,
    user_id: i64,
    name: String,
) -> Result<ChatGroupRecord, String> {
    tracing::info!("create_chat_group called");
    let user_dir = user_session_dir(&state, user_id)?;
    fs::create_dir_all(&user_dir).map_err(|err| err.to_string())?;
    let base = sanitize_storage_id(name.trim(), "group");
    let mut id = base.clone();
    for index in 2.. {
        if !user_dir.join(&id).exists() {
            break;
        }
        id = format!("{base}-{index}");
    }
    let group = ChatGroupRecord {
        id: id.clone(),
        name: name.trim().to_string(),
    };
    if group.name.is_empty() {
        return Err("Group name is required.".into());
    }
    write_group_metadata(&user_dir.join(id), &group)?;
    Ok(group)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id, group_id = %group_id), err)]
fn delete_chat_group(
    state: State<'_, AppState>,
    user_id: i64,
    group_id: String,
) -> Result<(), String> {
    tracing::info!("delete_chat_group called");
    let dir = group_dir(&state, user_id, &group_id)?;
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id, group_id = %group_id))]
fn list_chat_sessions(
    state: State<'_, AppState>,
    user_id: i64,
    group_id: String,
) -> Result<Vec<ChatSessionRecord>, String> {
    if group_id.trim().is_empty() {
        migrate_legacy_ungrouped_sessions(&state, user_id)?;
    }
    let dir = group_dir(&state, user_id, &group_id)?;
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut sessions = Vec::new();
    for entry in fs::read_dir(dir).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        if !entry.file_type().map_err(|err| err.to_string())?.is_file() {
            continue;
        }
        let path = entry.path();
        if path.file_name().and_then(|name| name.to_str()) == Some("group.json") {
            continue;
        }
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let json = fs::read_to_string(path).map_err(|err| err.to_string())?;
        if let Ok(session) = serde_json::from_str::<ChatSessionRecord>(&json) {
            sessions.push(session);
        }
    }
    sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(sessions)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id, group_id = %group_id, session_id = %session.id), err)]
fn save_chat_session(
    state: State<'_, AppState>,
    user_id: i64,
    group_id: String,
    session: ChatSessionRecord,
) -> Result<(), String> {
    if group_id.trim().is_empty() {
        migrate_legacy_ungrouped_sessions(&state, user_id)?;
    }
    let dir = group_dir(&state, user_id, &group_id)?;
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let file_name = format!("{}.json", sanitize_storage_id(&session.id, "session"));
    let json = serde_json::to_string_pretty(&session).map_err(|err| err.to_string())?;
    fs::write(dir.join(file_name), json).map_err(|err| err.to_string())
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id, group_id = %group_id, session_id = %session_id), err)]
fn delete_chat_session(
    state: State<'_, AppState>,
    user_id: i64,
    group_id: String,
    session_id: String,
) -> Result<(), String> {
    tracing::info!("delete_chat_session called");
    let dir = group_dir(&state, user_id, &group_id)?;
    let path = dir.join(format!(
        "{}.json",
        sanitize_storage_id(&session_id, "session")
    ));
    if path.exists() {
        fs::remove_file(path).map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id, group_id = %group_id, session_id = %session_id), err)]
fn reveal_chat_session(
    state: State<'_, AppState>,
    user_id: i64,
    group_id: String,
    session_id: String,
) -> Result<(), String> {
    let path = chat_session_file_path(&state, user_id, &group_id, &session_id)?;
    if !path.exists() {
        return Err("Chat session file was not found.".into());
    }
    #[cfg(target_os = "macos")]
    let status = Command::new("open")
        .arg("-R")
        .arg(&path)
        .status()
        .map_err(|err| format!("Unable to reveal chat session in Finder: {err}"))?;
    #[cfg(target_os = "windows")]
    let status = Command::new("explorer")
        .arg(format!("/select,{}", path.display()))
        .status()
        .map_err(|err| format!("Unable to reveal chat session in Explorer: {err}"))?;
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let status = Command::new("xdg-open")
        .arg(path.parent().unwrap_or_else(|| std::path::Path::new(".")))
        .status()
        .map_err(|err| format!("Unable to open chat session folder: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Opening the chat session location failed.".into())
    }
}

#[tauri::command]
#[tracing::instrument(skip_all)]
fn get_settings(
    state: State<'_, AppState>,
    requester_role: String,
) -> Result<SettingsRecord, String> {
    require_admin(&requester_role)?;
    state.db.get_settings()
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(host = %input.host, port = input.port), err)]
fn save_settings(
    state: State<'_, AppState>,
    input: SaveSettingsRequest,
    requester_role: String,
) -> Result<SettingsRecord, String> {
    require_admin(&requester_role)?;
    tracing::info!("save_settings called");
    state.db.save_settings(input)
}

#[tauri::command]
async fn start_server(
    state: State<'_, AppState>,
    requester_role: String,
) -> Result<ServerStatus, String> {
    require_admin(&requester_role)?;
    tracing::info!("start_server called");
    let status = state
        .server
        .start(
            state.db.clone(),
            state.runtime.clone(),
            state.session_store_dir.clone(),
        )
        .await?;
    tracing::info!(host = %status.host, port = status.port, "server started");
    // Write PID file so `llmeter server status` reflects the UI-started server
    let pid_path = server_pid_path(&state.database_path);
    let _ = std::fs::write(&pid_path, std::process::id().to_string());
    Ok(status)
}

#[tauri::command]
fn stop_server(state: State<'_, AppState>, requester_role: String) -> Result<ServerStatus, String> {
    require_admin(&requester_role)?;
    tracing::info!("stop_server called");
    let status = state.server.stop();
    // Remove PID file so `llmeter server status` reflects the stopped state
    let pid_path = server_pid_path(&state.database_path);
    let _ = std::fs::remove_file(&pid_path);
    Ok(status)
}

#[tauri::command]
#[tracing::instrument(skip_all)]
fn get_server_status(
    state: State<'_, AppState>,
    requester_role: String,
) -> Result<ServerStatus, String> {
    require_admin(&requester_role)?;
    Ok(state.server.status())
}

fn server_pid_path(database_path: &std::path::Path) -> std::path::PathBuf {
    database_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("llmeter-daemon.pid")
}

fn daemon_pid_running(database_path: &std::path::Path) -> bool {
    let pid_path = server_pid_path(database_path);
    let Some(pid) = std::fs::read_to_string(&pid_path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
    else {
        return false;
    };
    // The app writes its own id here while its API server runs.
    if pid == std::process::id() {
        return false;
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

#[tauri::command]
#[tracing::instrument(skip_all)]
fn get_public_server_status(state: State<'_, AppState>) -> Result<ServerStatus, String> {
    let mut status = state.server.status();
    // Always reflect current DB settings so host/port stay correct after config changes
    if let Ok(settings) = state.db.get_settings() {
        status.host = settings.host;
        status.port = settings.port;
    }
    // If the in-process server isn't running, check for a CLI-started daemon process
    if status.state != "running" && daemon_pid_running(&state.database_path) {
        status.state = "running".into();
        status.error = None;
    }
    Ok(status)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(model_id, ?context_length, ?n_threads), err)]
async fn load_model(
    state: State<'_, AppState>,
    model_id: i64,
    context_length: Option<u32>,
    n_threads: Option<u32>,
    load_settings: Option<ModelLoadSettings>,
    requester_role: String,
) -> Result<Vec<LoadedModelStatus>, String> {
    require_admin(&requester_role)?;
    tracing::info!("load_model started");
    let statuses = state
        .runtime
        .load_model(
            &state.db,
            model_id,
            context_length,
            n_threads,
            load_settings,
        )
        .await?;
    tracing::info!("load_model completed");
    Ok(statuses)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(model_name = ?model_name), err)]
async fn eject_model(
    state: State<'_, AppState>,
    model_name: Option<String>,
    requester_role: String,
) -> Result<Vec<LoadedModelStatus>, String> {
    require_admin(&requester_role)?;
    tracing::info!("eject_model called");
    state.runtime.eject_model(model_name).await
}

#[tauri::command]
#[tracing::instrument(skip_all)]
async fn loaded_model_status(state: State<'_, AppState>) -> Result<Vec<LoadedModelStatus>, String> {
    Ok(state.runtime.statuses().await)
}

#[tauri::command]
#[tracing::instrument(skip_all)]
async fn get_model_logs(
    state: State<'_, AppState>,
    requester_role: String,
) -> Result<Vec<String>, String> {
    require_admin(&requester_role)?;
    Ok(state.runtime.logs().await)
}

#[tauri::command]
#[tracing::instrument(skip_all)]
async fn clear_model_logs(
    state: State<'_, AppState>,
    requester_role: String,
) -> Result<(), String> {
    require_admin(&requester_role)?;
    tracing::info!("model logs cleared");
    state.runtime.clear_logs().await;
    Ok(())
}

#[tauri::command]
#[tracing::instrument(skip_all)]
fn list_users(state: State<'_, AppState>, requester_role: String) -> Result<Vec<UserAccount>, String> {
    require_admin(&requester_role)?;
    state.db.list_users()
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(username = %input.username, role = %input.role), err)]
fn create_user(
    state: State<'_, AppState>,
    input: CreateUserRequest,
    requester_role: String,
) -> Result<UserAccount, String> {
    require_admin(&requester_role)?;
    tracing::info!("create_user called");
    state.db.create_user(input)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id = input.id, username = %input.username), err)]
fn update_user(
    state: State<'_, AppState>,
    input: UpdateUserRequest,
    requester_role: String,
) -> Result<UserAccount, String> {
    require_admin(&requester_role)?;
    tracing::info!(enabled = input.enabled, role = %input.role, "update_user called");
    state.db.update_user(input)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id), err)]
fn delete_user(state: State<'_, AppState>, user_id: i64, requester_role: String) -> Result<(), String> {
    require_admin(&requester_role)?;
    tracing::info!("delete_user called");
    state.db.delete_user(user_id)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id = ?user_id))]
fn list_api_keys(
    state: State<'_, AppState>,
    user_id: Option<i64>,
) -> Result<Vec<ApiKeyRecord>, String> {
    state.db.list_api_keys(user_id)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(user_id, label = %label), err)]
fn create_api_key(
    state: State<'_, AppState>,
    user_id: i64,
    label: String,
) -> Result<CreatedApiKey, String> {
    tracing::info!("create_api_key called");
    state.db.create_api_key(user_id, label)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(key_id), err)]
fn delete_api_key(state: State<'_, AppState>, key_id: i64) -> Result<(), String> {
    tracing::info!("delete_api_key called");
    state.db.delete_api_key(key_id)
}

/// The requester's usage today and this month; admins can ask for `scope` "all".
#[tauri::command]
fn user_usage(state: State<'_, AppState>, requester_user_id: i64, requester_role: String, scope: Option<String>) -> Result<Vec<UserUsage>, String> {
    let all = requester_role == "admin" && scope.as_deref() == Some("all");
    state.db.user_usage((!all).then_some(requester_user_id))
}

#[tauri::command]
fn list_usage_limits(state: State<'_, AppState>, requester_role: String) -> Result<Vec<UsageLimit>, String> {
    require_admin(&requester_role)?;
    state.db.usage_limits(None)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(scope = %input.scope, target_id = input.target_id), err)]
fn set_usage_limit(state: State<'_, AppState>, input: SetUsageLimitRequest, requester_role: String) -> Result<(), String> {
    require_admin(&requester_role)?;
    state.db.set_usage_limit(input)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(requester_user_id, search = ?search))]
fn list_logs(
    state: State<'_, AppState>,
    search: Option<String>,
    requester_user_id: i64,
    requester_role: String,
) -> Result<Vec<RequestLogRecord>, String> {
    state
        .db
        .list_logs(search, requester_user_id, requester_role)
}

#[tauri::command]
async fn queue_status(
    state: State<'_, AppState>,
    requester_user_id: i64,
    requester_role: String,
    scope: Option<String>,
) -> Result<crate::types::QueueSnapshot, String> {
    Ok(crate::model_runtime::queue_status(
        &state.db,
        &state.runtime,
        requester_user_id,
        &requester_role,
        scope.as_deref(),
    )
    .await)
}

#[tauri::command]
async fn chat(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    model: String,
    messages: Vec<crate::inference::ChatMessage>,
    params: Option<InferenceParams>,
    user_id: i64,
    request_id: Option<String>,
) -> Result<serde_json::Value, String> {
    let emit_id = request_id.clone();
    let on_delta = move |delta: &str| {
        if let Some(id) = &emit_id {
            let _ = app.emit("chat-delta", serde_json::json!({ "request_id": id, "delta": delta }));
        }
    };
    crate::chat_service::run_app_chat(
        &state.db,
        &state.runtime,
        crate::chat_service::AppChatRequest { user_id, model, messages, params, request_id, source: "desktop" },
        &on_delta,
    )
    .await
}

#[tauri::command]
fn list_skills(state: State<'_, AppState>) -> Result<Vec<crate::skills::SkillRecord>, String> {
    state.db.list_skills()
}

#[tauri::command]
fn save_skill(
    state: State<'_, AppState>,
    id: Option<i64>,
    content: String,
    requester_role: String,
) -> Result<crate::skills::SkillRecord, String> {
    require_admin(&requester_role)?;
    state.db.save_skill(id, &content)
}

#[tauri::command]
fn delete_skill(state: State<'_, AppState>, id: i64, requester_role: String) -> Result<(), String> {
    require_admin(&requester_role)?;
    state.db.delete_skill(id)
}

#[tauri::command]
fn list_model_prices(state: State<'_, AppState>, requester_role: String) -> Result<Vec<ModelPriceRecord>, String> {
    require_admin(&requester_role)?;
    state.db.list_model_prices()
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(model = %input.model), err)]
fn set_model_price(state: State<'_, AppState>, input: SetModelPriceRequest, requester_role: String) -> Result<(), String> {
    require_admin(&requester_role)?;
    state.db.set_model_price(input)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(requester_user_id, scope = ?scope))]
fn dashboard(
    state: State<'_, AppState>,
    requester_user_id: i64,
    requester_role: String,
    scope: Option<String>,
    start_ts: Option<i64>,
    end_ts: Option<i64>,
    filter_user_id: Option<i64>,
    filter_model: Option<String>,
) -> Result<DashboardSummary, String> {
    state
        .db
        .dashboard(requester_user_id, requester_role, scope, start_ts, end_ts, filter_user_id, filter_model)
}

#[tauri::command]
#[tracing::instrument(skip_all, fields(requester_user_id))]
fn usage_detail(
    state: State<'_, AppState>,
    requester_user_id: i64,
    requester_role: String,
    filter: UsageDetailFilter,
) -> Result<UsageDetail, String> {
    state.db.usage_detail(requester_user_id, &requester_role, filter)
}

#[tauri::command]
fn get_system_memory() -> serde_json::Value {
    use sysinfo::System;
    let mut sys = System::new();
    sys.refresh_memory();
    serde_json::json!({
        "total_bytes": sys.total_memory(),
        "available_bytes": sys.available_memory(),
    })
}

#[tauri::command]
async fn get_hardware_profile() -> Result<hardware::HardwareProfile, String> {
    tauri::async_runtime::spawn_blocking(hardware::detect).await.map_err(|err| err.to_string())
}

/// What describes an imported model's structure: `config.json` of an MLX folder, or the first
/// `max_bytes` of a GGUF file (its header). The load settings estimate from it how much context
/// fits in memory.
#[tauri::command]
fn read_model_header(state: State<'_, AppState>, model_id: i64, max_bytes: u64) -> Result<tauri::ipc::Response, String> {
    use std::io::Read;
    let model = state.db.get_model_by_id(model_id)?.ok_or("Model not found.")?;
    let path = std::path::Path::new(&model.path);
    let file = if path.is_dir() { path.join("config.json") } else { path.to_path_buf() };
    let mut bytes = Vec::new();
    std::fs::File::open(&file)
        .and_then(|f| f.take(max_bytes.min(16 * 1024 * 1024)).read_to_end(&mut bytes))
        .map_err(|e| format!("Could not read {}: {e}", file.display()))?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
fn get_speed_calibration(state: State<'_, AppState>) -> Result<Vec<SpeedSample>, String> {
    state.db.speed_calibration()
}

#[tauri::command]
fn cancel_chat(state: State<'_, AppState>, request_id: String) {
    state.runtime.cancel_chat(&request_id);
}

#[tauri::command]
async fn cancel_download(
    state: State<'_, AppState>,
    download_id: String,
) -> Result<(), String> {
    state.cancelled_downloads.lock().unwrap().insert(download_id);
    Ok(())
}

#[tauri::command]
fn get_cli_binary_path() -> Option<String> {
    if cfg!(debug_assertions) {
        return None;
    }
    std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
}

pub fn run_cli(args: &[String]) -> i32 {
    cli::run(args)
}

pub fn run_daemon_worker(args: &[String]) -> i32 {
    cli::run_daemon_worker(args)
}

/// Sends `tracing` output to a daily file, {log_dir}/llmeter.log.YYYY-MM-DD. Keep the guard:
/// dropping it stops the writing.
fn init_file_log(log_dir: &Path) -> std::io::Result<tracing_appender::non_blocking::WorkerGuard> {
    std::fs::create_dir_all(log_dir)?;
    let (writer, guard) = tracing_appender::non_blocking(tracing_appender::rolling::daily(log_dir, "llmeter.log"));
    tracing_subscriber::fmt().with_writer(writer).with_target(true).with_ansi(false).init();
    Ok(guard)
}

/// Checks at startup that the programs models run on are there, and installs what is missing.
/// Loading a model waits for the same install. Failures are logged and retried at the next
/// start or model load.
fn start_environment_check(db: Db, runtime: ModelRuntime) {
    tauri::async_runtime::spawn(async move {
        if let Ok(path) = llama_server::ensure(&db, &runtime).await {
            tracing::info!("environment check: llama-server at {}", path.display());
        }
        if mlx_env::ensure(&db, &runtime).await.is_ok() && mlx_env::ensure_embeddings(&db, &runtime).await.is_ok() {
            tracing::info!("environment check: MLX finished");
        }
    });
}

pub fn run() {
    let builder = tauri::Builder::default();
    // Dev-only: lets Claude Code inspect and screenshot the running app via the Tauri MCP server.
    #[cfg(debug_assertions)]
    let builder = builder.plugin(
        tauri_plugin_mcp_bridge::Builder::new()
            .bind_address("127.0.0.1")
            .build(),
    );
    builder
        .setup(|app| {
            let app_data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from(".").join("data"));
            let db_path = app_data_dir.join("llmeter.sqlite");
            let model_store_dir = app_data_dir.join("models");
            let session_store_dir = app_data_dir.join("sessions");
            let hf_cache_dir = app_data_dir.join("huggingface-cache");
            let python_env_dir = app_data_dir.join("python-envs").join("hf-to-gguf");
            let log_dir = app_data_dir.join("logs");

            std::fs::create_dir_all(&session_store_dir)
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
            std::fs::create_dir_all(&hf_cache_dir)
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;

            let log_guard = init_file_log(&log_dir)?;

            tracing::info!(log_dir = %log_dir.display(), "LLMeter starting — log file initialised");

            let db = Db::new(db_path.clone(), model_store_dir);
            db.init()
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
            let runtime = ModelRuntime::new();
            start_environment_check(db.clone(), runtime.clone());
            let server = ServerManager::new();
            let auto_start_db = db.clone();
            let auto_start_runtime = runtime.clone();
            let auto_start_server = server.clone();
            let auto_start_sessions = session_store_dir.clone();
            let auto_eject_runtime = runtime.clone();
            app.manage(AppState {
                db,
                runtime,
                server,
                app_data_dir,
                database_path: db_path,
                session_store_dir,
                hf_cache_dir,
                python_env_dir,
                cancelled_downloads: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
                _log_guard: log_guard,
            });
            tauri::async_runtime::spawn(async move {
                auto_eject_runtime.start_auto_eject_loop();
                match auto_start_server
                    .ensure_service(auto_start_db, auto_start_runtime, auto_start_sessions)
                    .await
                {
                    Ok(status) => tracing::info!(
                        host = %status.host,
                        port = status.port,
                        state = %status.state,
                        "local HTTP control service ready"
                    ),
                    Err(err) => tracing::warn!(error = %err, "local HTTP control service failed"),
                }
            });
            // Ctrl-C in `tauri dev`, `kill`, logout: quit the same way as Cmd+Q.
            let signal_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if cli::wait_for_shutdown_signal().await.is_ok() {
                    tracing::info!("shutdown signal received");
                    signal_app.exit(0);
                }
            });
            // A missing tray (e.g. no status notifier on some Linux desktops) must not stop the app.
            if let Err(err) = tray::setup(app.handle()) {
                tracing::warn!(error = %err, "menu bar status icon unavailable");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_setup_state,
            setup_admin,
            login,
            change_password,
            reset_password_with_recovery_code,
            reset_password_on_this_computer,
            admin_reset_password,
            generate_recovery_codes,
            recovery_code_status,
            list_auth_events,
            read_chat_attachment,
            open_external_url,
            scan_model_store,
            list_models,
            import_model,
            delete_model,
            download_model,
            download_and_convert_hf_model,
            download_mlx_model,
            get_model_store_dir,
            get_app_storage_dirs,
            list_backups,
            create_backup,
            restore_backup,
            list_chat_groups,
            create_chat_group,
            delete_chat_group,
            list_chat_sessions,
            save_chat_session,
            delete_chat_session,
            reveal_chat_session,
            get_settings,
            save_settings,
            start_server,
            stop_server,
            get_server_status,
            get_public_server_status,
            load_model,
            eject_model,
            loaded_model_status,
            refresh_model_type,
            set_model_mmproj_path,
            get_model_logs,
            clear_model_logs,
            list_users,
            create_user,
            update_user,
            delete_user,
            list_api_keys,
            create_api_key,
            delete_api_key,
            user_usage,
            list_usage_limits,
            set_usage_limit,
            list_logs,
            queue_status,
            dashboard,
            list_model_prices,
            set_model_price,
            usage_detail,
            chat,
            get_system_memory,
            get_hardware_profile,
            read_model_header,
            get_speed_calibration,
            cancel_download,
            cancel_chat,
            list_skills,
            save_skill,
            delete_skill,
            get_cli_binary_path,
            tray::tray_snapshot,
            tray::tray_open_main,
            tray::tray_hide,
            tray::tray_quit
        ])
        .on_window_event(|window, event| {
            // macOS convention: closing the window hides it rather than
            // destroying it, so the app stays alive in the Dock and can be
            // reopened by clicking the icon.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("error building LLMeter")
        .run(|app_handle, event| {
            match event {
                // Dock icon clicked while app is running — show the window.
                // `Reopen` only exists on Apple platforms, so the arm must be
                // gated the same way the variant is or Linux/Windows won't compile.
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                tauri::RunEvent::Reopen { has_visible_windows, .. } => {
                    if !has_visible_windows {
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                }
                // Cmd+Q (or programmatic exit) — kill child processes first.
                // A restart cannot be held back; `Exit` below cleans up for it.
                tauri::RunEvent::ExitRequested { code: Some(tauri::RESTART_EXIT_CODE), .. } => {}
                tauri::RunEvent::ExitRequested { api, .. } => {
                    static CLEANING_UP: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    if CLEANING_UP.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    api.prevent_exit();
                    let app_handle = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Some(state) = app_handle.try_state::<AppState>() {
                            state.runtime.shutdown_all().await;
                            let pid_path = server_pid_path(&state.database_path);
                            let _ = std::fs::remove_file(&pid_path);
                        }
                        app_handle.exit(0);
                    });
                }
                // Some quits (e.g. the Dock menu on macOS) skip ExitRequested. The process
                // ends when this returns, so stop whatever is left before that.
                tauri::RunEvent::Exit => {
                    if let Some(state) = app_handle.try_state::<AppState>() {
                        tauri::async_runtime::block_on(state.runtime.shutdown_all());
                        let _ = std::fs::remove_file(server_pid_path(&state.database_path));
                    }
                }
                _ => {}
            }
        });
}

#[cfg(all(test, unix))]
mod daemon_pid_tests {
    #[test]
    fn daemon_pid_running_ignores_this_process() {
        let dir = std::env::temp_dir().join(format!("llmeter-daemon-pid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("llmeter.sqlite");
        let running = |pid: u32| {
            std::fs::write(super::server_pid_path(&db), pid.to_string()).unwrap();
            super::daemon_pid_running(&db)
        };
        assert!(!running(std::process::id()));
        assert!(running(std::os::unix::process::parent_id()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod progress_throttle_tests {
    use super::ProgressThrottle;

    #[test]
    fn progress_throttle_emits_once_per_percent() {
        let mut throttle = ProgressThrottle::new();
        let total = Some(10_000);
        let emitted = (0..=10_000u64)
            .step_by(7)
            .filter(|bytes| throttle.ready(*bytes, total))
            .count();
        // 0% .. 99% (10_000 itself is not a multiple of 7, so 100% comes from the final event).
        assert_eq!(emitted, 100);
        assert!(throttle.ready(10_000, total));
        assert!(!throttle.ready(10_000, total));
    }

    #[test]
    fn progress_throttle_falls_back_to_time_without_total() {
        let mut throttle = ProgressThrottle::new();
        assert!(throttle.ready(1, None));
        assert!(!throttle.ready(2, None));
        assert!(!throttle.ready(3, Some(0)));
    }
}
