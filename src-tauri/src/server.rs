use crate::auth::{now_ts, token_estimate};
use crate::db::{APP_SESSION_LABEL, AuthContext, Db, SOURCE_WEB, WEB_SESSION_LABEL};
use crate::inference::{
    PartialReply,
    run_chat, run_chat_with, ChatCompletionRequest, ChatCompletionResponse, ChatMessage,
    ChatContentPart, ChatImageUrl, ChatMessageContent,
};
use crate::model_runtime::{ModelRuntime, TaskOwner};
use crate::tls::{is_loopback_host, ConnInfo, SecureListener, Tls};
use crate::types::{
    ChangePasswordRequest, ChatGroupRecord, ChatSessionChange, CreateUserRequest, LoginRequest,
    LogFilter, ModelLoadSettings, RecoveryResetRequest, RequestLogRecord, ServerStatus, SetupAdminRequest,
    UpdateUserRequest,
};
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::header;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use reqwest;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tower_http::cors::CorsLayer;

#[derive(Debug, Clone)]
pub struct ServerManager {
    inner: Arc<Mutex<ServerInner>>,
    stopped: Arc<tokio::sync::Notify>,
}

#[derive(Debug)]
struct ServerInner {
    status: ServerStatus,
    shutdown: Option<oneshot::Sender<()>>,
}

#[derive(Clone)]
struct ApiState {
    db: Db,
    runtime: ModelRuntime,
    server: ServerManager,
    session_store_dir: PathBuf,
    client: reqwest::Client,
}

impl ServerManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(ServerInner {
                status: ServerStatus {
                    state: "stopped".into(),
                    host: "127.0.0.1".into(),
                    port: 1234,
                    error: None,
                },
                shutdown: None,
            })),
            stopped: Default::default(),
        }
    }

    pub fn status(&self) -> ServerStatus {
        self.inner
            .lock()
            .expect("server mutex poisoned")
            .status
            .clone()
    }

    pub async fn start(
        &self,
        db: Db,
        runtime: ModelRuntime,
        session_store_dir: PathBuf,
    ) -> Result<ServerStatus, String> {
        self.ensure_service(db, runtime, session_store_dir).await?;
        Ok(self.start_api())
    }

    pub fn start_api(&self) -> ServerStatus {
        let mut inner = self.inner.lock().expect("server mutex poisoned");
        inner.status.state = "running".into();
        inner.status.error = None;
        inner.status.clone()
    }

    pub async fn ensure_service(
        &self,
        db: Db,
        runtime: ModelRuntime,
        session_store_dir: PathBuf,
    ) -> Result<ServerStatus, String> {
        let settings = db.get_settings()?;
        {
            let mut inner = self.inner.lock().expect("server mutex poisoned");
            if inner.shutdown.is_some() {
                return Ok(inner.status.clone());
            }
            inner.status = ServerStatus {
                state: "stopped".into(),
                host: settings.host.clone(),
                port: settings.port,
                error: None,
            };
        }

        let addr = format!("{}:{}", settings.host, settings.port);
        let listener = match TcpListener::bind(&addr).await {
            Ok(listener) => listener,
            Err(err) => {
                let mut inner = self.inner.lock().expect("server mutex poisoned");
                inner.status = ServerStatus {
                    state: "error".into(),
                    host: settings.host,
                    port: settings.port,
                    error: Some(err.to_string()),
                };
                return Err(format!("cannot listen on {addr}: {err}"));
            }
        };

        // Without a certificate the server must not start, rather than run unencrypted.
        let tls = if is_loopback_host(&settings.host) {
            None
        } else {
            match Tls::load_or_create(&db.tls_dir()) {
                Ok(tls) => Some(tls),
                Err(err) => {
                    let mut inner = self.inner.lock().expect("server mutex poisoned");
                    let message = format!("HTTPS setup failed: {err}");
                    inner.status.state = "error".into();
                    inner.status.error = Some(message.clone());
                    return Err(message);
                }
            }
        };

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        // Room for images, which clients resend with every turn; axum's default is 2 MB.
        let with_images = || axum::extract::DefaultBodyLimit::max(MAX_CHAT_BODY_BYTES);
        // Pages of other websites may call the public API (with a key), but never `/web/*`.
        let public_api = Router::new()
            .route("/v1/models", get(list_models))
            .route("/v1/messages", post(anthropic_messages).layer(with_images()))
            .route("/v1/chat/completions", post(chat_completions).layer(with_images()))
            .route("/v1/embeddings", post(embeddings))
            .route("/api/v1/chat", post(simple_chat))
            .layer(CorsLayer::permissive());
        let app = Router::new()
            .route("/web/setup-state", get(web_setup_state))
            .route("/web/setup", post(web_setup))
            .route("/web/login", post(web_login))
            .route("/web/change-password", post(web_change_password))
            .route("/web/recovery/reset", post(web_recovery_reset))
            .route("/web/recovery-codes", get(web_recovery_code_status).post(web_generate_recovery_codes))
            .route("/web/dashboard", get(web_dashboard_data))
            .route("/web/logs", get(web_logs))
            .route("/web/logs/page", get(web_log_page))
            .route("/web/logs/detail", get(web_log_detail))
            .route("/web/usage-detail", get(web_usage_detail))
            .route("/web/queue", get(web_queue))
            .route("/web/usage", get(web_usage))
            .route("/web/server", get(web_server_state))
            .route("/web/admin/server/start", post(web_admin_start_server))
            .route("/web/admin/server/stop", post(web_admin_stop_server))
            .route("/web/models", get(web_models))
            .route("/web/admin/models/logs", get(web_admin_model_logs))
            .route("/web/admin/models/logs/clear", post(web_admin_clear_model_logs))
            .route("/web/admin/models/load", post(web_admin_load_model))
            .route("/web/admin/models/eject", post(web_admin_eject_model))
            .route("/web/admin/models/delete", post(web_admin_delete_model))
            .route("/web/admin/downloads", get(web_admin_downloads).post(web_admin_queue_download))
            .route("/web/admin/downloads/clear", post(web_admin_clear_downloads))
            .route("/web/admin/downloads/cancel", post(web_admin_cancel_download))
            .route(
                "/web/chat/groups",
                get(web_chat_groups).post(web_create_chat_group),
            )
            .route("/web/chat/groups/delete", post(web_delete_chat_group))
            .route(
                "/web/chat/sessions",
                get(web_chat_sessions).post(web_save_chat_session).layer(with_images()),
            )
            .route("/web/chat/messages", get(web_chat_messages).post(web_append_chat_message).layer(with_images()))
            .route("/web/chat/sessions/delete", post(web_delete_chat_session))
            .route("/web/chat/attachments", get(web_load_chat_attachment).post(web_save_chat_attachment).layer(with_images()))
            .route("/web/chat", post(web_chat).layer(with_images()))
            .route("/web/chat/cancel", post(web_chat_cancel))
            .route("/web/skills", get(web_skills))
            .route("/web/settings", get(web_settings))
            .route("/web/me", get(web_me))
            .route("/web/logout", post(web_logout))
            .route("/web/profile", post(web_update_profile))
            .route("/web/api-keys", get(web_api_keys).post(web_create_api_key))
            .route("/web/api-keys/delete", post(web_delete_api_key))
            .route("/web/admin", get(web_admin_state))
            .route("/web/admin/users", post(web_admin_create_user))
            .route("/web/admin/users/update", post(web_admin_update_user))
            .route("/web/admin/users/delete", post(web_admin_delete_user))
            .route("/web/admin/api-keys", post(web_admin_create_api_key))
            .route("/web/admin/api-keys/delete", post(web_admin_delete_api_key))
            .merge(public_api)
            .fallback(web_ui)
            .layer(axum::middleware::from_fn_with_state(
                self.clone(),
                web_running_guard,
            ))
            .layer(axum::middleware::from_fn(require_https))
            .with_state(ApiState {
                db: db.clone(),
                runtime,
                server: self.clone(),
                session_store_dir,
                client: reqwest::Client::new(),
            });

        {
            let mut inner = self.inner.lock().expect("server mutex poisoned");
            inner.shutdown = Some(shutdown_tx);
            inner.status = ServerStatus {
                state: "stopped".into(),
                host: settings.host.clone(),
                port: settings.port,
                error: None,
            };
        }

        tokio::spawn(async move {
            let service = app.into_make_service_with_connect_info::<ConnInfo>();
            let _ = axum::serve(SecureListener::new(listener, tls), service)
                .with_graceful_shutdown(async {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Ok(self.status())
    }

    pub fn stop(&self) -> ServerStatus {
        let mut inner = self.inner.lock().expect("server mutex poisoned");
        if let Some(tx) = inner.shutdown.take() {
            let _ = tx.send(());
        }
        inner.status.state = "stopped".into();
        inner.status.error = None;
        self.stopped.notify_one();
        inner.status.clone()
    }

    /// Returns once `stop` was called. Only the command-line server waits for this: it ends then.
    pub async fn stopped(&self) {
        self.stopped.notified().await;
    }
}

#[derive(Debug, Deserialize)]
struct LogsQuery {
    search: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UsageDetailQuery {
    scope: Option<String>,
    start_ts: Option<i64>,
    end_ts: Option<i64>,
    filter_user_id: Option<i64>,
    /// Model names separated by newlines; empty means every model.
    models: Option<String>,
    search: Option<String>,
    request_model: Option<String>,
    request_user_id: Option<i64>,
    request_endpoint: Option<String>,
    request_status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DashboardQuery {
    scope: Option<String>,
    start_ts: Option<i64>,
    end_ts: Option<i64>,
    filter_user_id: Option<i64>,
    filter_model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebCreateApiKeyRequest {
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebDeleteApiKeyRequest {
    key_id: i64,
}

#[derive(Debug, Deserialize)]
struct WebDeleteModelRequest {
    model_id: i64,
}

#[derive(Debug, Deserialize)]
struct WebLoadModelRequest {
    model_id: i64,
    context_length: Option<u32>,
    n_threads: Option<u32>,
    load_settings: Option<ModelLoadSettings>,
}

#[derive(Debug, Deserialize)]
struct WebEjectModelRequest {
    model_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebGenerateRecoveryCodesRequest {
    password: String,
}

#[derive(Debug, Deserialize)]
struct WebUpdateProfileRequest {
    username: String,
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct WebAdminCreateApiKeyRequest {
    user_id: i64,
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebAdminDeleteUserRequest {
    user_id: i64,
}

#[derive(Debug, Deserialize)]
struct WebChatSessionsQuery {
    group_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebCreateChatGroupRequest {
    name: String,
}

#[derive(Debug, Deserialize)]
struct WebDeleteChatGroupRequest {
    group_id: String,
}

#[derive(Debug, Deserialize)]
struct WebSaveChatSessionRequest {
    group_id: String,
    session: ChatSessionChange,
}

#[derive(Debug, Deserialize)]
struct WebSaveChatAttachmentRequest {
    group_id: String,
    session_id: String,
    attachment: crate::types::ChatAttachmentFile,
}

#[derive(Debug, Deserialize)]
struct WebChatAttachmentQuery {
    #[serde(default)]
    group_id: String,
    session_id: String,
    file: String,
    mime: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebChatMessagesQuery {
    #[serde(default)]
    group_id: String,
    session_id: String,
    before: Option<usize>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct WebAppendChatMessageRequest {
    group_id: String,
    session_id: String,
    message: crate::types::ChatMessageRecord,
    updated_at: i64,
}

#[derive(Debug, Deserialize)]
struct WebDeleteChatSessionRequest {
    group_id: String,
    session_id: String,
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

fn web_legacy_user_session_dir(state: &ApiState, user_id: i64) -> PathBuf {
    state.session_store_dir.join(format!("user_{user_id}"))
}

fn web_user_session_dir(state: &ApiState, user_id: i64) -> Result<PathBuf, String> {
    let uid = state.db.get_user_uid(user_id)?;
    Ok(state.session_store_dir.join(format!("user_{uid}")))
}

fn web_migrate_legacy_user_session_dir(state: &ApiState, user_id: i64) -> Result<(), String> {
    let legacy_dir = web_legacy_user_session_dir(state, user_id);
    let uid_dir = web_user_session_dir(state, user_id)?;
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

fn web_migrate_legacy_ungrouped_sessions(state: &ApiState, user_id: i64) -> Result<(), String> {
    web_migrate_legacy_user_session_dir(state, user_id)?;
    let user_dir = web_user_session_dir(state, user_id)?;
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

fn web_group_dir(state: &ApiState, user_id: i64, group_id: &str) -> Result<PathBuf, String> {
    web_migrate_legacy_user_session_dir(state, user_id)?;
    let user_dir = web_user_session_dir(state, user_id)?;
    if group_id.trim().is_empty() {
        Ok(user_dir)
    } else {
        Ok(user_dir.join(sanitize_storage_id(group_id, "group")))
    }
}

fn write_web_group_metadata(dir: &std::path::Path, group: &ChatGroupRecord) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    let json = serde_json::to_string_pretty(group).map_err(|err| err.to_string())?;
    fs::write(dir.join("group.json"), json).map_err(|err| err.to_string())
}

async fn web_setup_state(State(state): State<ApiState>) -> Response {
    match state.db.needs_setup() {
        Ok(needs_setup) => Json(json!({ "needs_setup": needs_setup })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_setup(
    State(state): State<ApiState>,
    ConnectInfo(conn): ConnectInfo<ConnInfo>,
    Json(payload): Json<SetupAdminRequest>,
) -> Response {
    // Otherwise whoever on the network opens the page first would own the server.
    if !conn.local {
        return api_error(StatusCode::FORBIDDEN, "Create the first admin account on the computer that runs LLMeter.");
    }
    match state.db.setup_admin(payload) {
        Ok(user) => match state.db.create_api_key(user.id, WEB_SESSION_LABEL.into()) {
            Ok(key) => Json(json!({ "user": user, "api_key": key.secret })).into_response(),
            Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
        },
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

async fn web_login(State(state): State<ApiState>, Json(payload): Json<LoginRequest>) -> Response {
    match state.db.login(payload) {
        // A temporary password only lets the user choose a new one: no session yet.
        Ok(user) if user.must_change_password => {
            Json(json!({ "user": user, "api_key": null })).into_response()
        }
        Ok(user) => {
            // Replace any existing "Web session" key so they don't accumulate.
            let _ = state.db.delete_labeled_api_keys(user.id, WEB_SESSION_LABEL);
            match state.db.create_api_key(user.id, WEB_SESSION_LABEL.into()) {
                Ok(key) => Json(json!({ "user": user, "api_key": key.secret })).into_response(),
                Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
            }
        }
        Err(err) => api_error(auth_failure_status(&err), &err),
    }
}

/// 429 for a locked-out username, 401 for everything else that fails to sign in.
fn auth_failure_status(err: &str) -> StatusCode {
    if err.starts_with("Too many failed attempts") {
        StatusCode::TOO_MANY_REQUESTS
    } else {
        StatusCode::UNAUTHORIZED
    }
}

/// Sign-in-free: proves the current (usually temporary) password and sets a new one.
async fn web_change_password(
    State(state): State<ApiState>,
    Json(payload): Json<ChangePasswordRequest>,
) -> Response {
    match state.db.change_password(payload, SOURCE_WEB) {
        Ok(user) => Json(json!({ "user": user })).into_response(),
        Err(err) if err.starts_with("Password must") || err.starts_with("Choose a password") => {
            api_error(StatusCode::BAD_REQUEST, &err)
        }
        Err(err) => api_error(auth_failure_status(&err), &err),
    }
}

/// Sign-in-free: resets a forgotten password with a recovery code.
async fn web_recovery_reset(
    State(state): State<ApiState>,
    Json(payload): Json<RecoveryResetRequest>,
) -> Response {
    match state.db.reset_password_with_recovery_code(payload, SOURCE_WEB) {
        Ok(result) => Json(result).into_response(),
        Err(err) if err.starts_with("Password must") => api_error(StatusCode::BAD_REQUEST, &err),
        Err(err) => api_error(auth_failure_status(&err), &err),
    }
}

async fn web_recovery_code_status(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "Invalid or missing API key."),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    match state.db.recovery_code_status(auth.user_id) {
        Ok(status) => Json(status).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_generate_recovery_codes(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebGenerateRecoveryCodesRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "Invalid or missing API key."),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    // 403 rather than 401 so the browser keeps its session on a mistyped password.
    if let Err(err) = state.db.verify_user_password(auth.user_id, &payload.password) {
        return api_error(StatusCode::FORBIDDEN, &err);
    }
    match state.db.generate_recovery_codes(auth.user_id, SOURCE_WEB) {
        Ok(codes) => Json(json!({ "codes": codes })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_dashboard_data(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<DashboardQuery>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to view dashboard data.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };

    // Per-user filtering is an admin view; other roles only ever see their own data.
    let is_admin = auth.role == "admin";
    match state.db.dashboard(
        auth.user_id,
        auth.role,
        query.scope,
        query.start_ts,
        query.end_ts,
        if is_admin { query.filter_user_id } else { None },
        query.filter_model,
    ) {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_usage_detail(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<UsageDetailQuery>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to view usage details.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let filter = crate::types::UsageDetailFilter {
        scope: query.scope,
        start_ts: query.start_ts,
        end_ts: query.end_ts,
        filter_user_id: query.filter_user_id,
        models: query
            .models
            .unwrap_or_default()
            .split('\n')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(String::from)
            .collect(),
        search: query.search,
        request_model: query.request_model,
        request_user_id: query.request_user_id,
        request_endpoint: query.request_endpoint,
        request_status: query.request_status,
    };
    // `usage_detail` ignores filter_user_id and scope widening for non-admins.
    match state.db.usage_detail(auth.user_id, &auth.role, filter) {
        Ok(detail) => Json(detail).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_logs(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<LogsQuery>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to view request logs.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };

    match state.db.list_logs(query.search, auth.user_id, auth.role) {
        Ok(logs) => Json(logs).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

/// One part of the logs without prompts and replies, for the Logs page.
async fn web_log_page(State(state): State<ApiState>, headers: HeaderMap, Query(filter): Query<LogFilter>) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "Enter a valid API key to view request logs."),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    match state.db.log_page(filter, auth.user_id, &auth.role) {
        Ok(page) => Json(page).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

#[derive(Deserialize)]
struct LogDetailQuery {
    id: i64,
}

async fn web_log_detail(State(state): State<ApiState>, headers: HeaderMap, Query(query): Query<LogDetailQuery>) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "Enter a valid API key to view request logs."),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    match state.db.get_log(query.id, auth.user_id, &auth.role) {
        Ok(log) => Json(log).into_response(),
        Err(err) => api_error(StatusCode::NOT_FOUND, &err),
    }
}

#[derive(Deserialize)]
struct QueueQuery {
    scope: Option<String>,
}

/// What the key's user has used today and this month, and their limits. Admins can ask for `scope=all`.
async fn web_usage(State(state): State<ApiState>, headers: HeaderMap, Query(query): Query<QueueQuery>) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "Enter a valid API key to view usage."),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let all = auth.role == "admin" && query.scope.as_deref() == Some("all");
    match state.db.user_usage((!all).then_some(auth.user_id)) {
        Ok(usage) => Json(usage).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

/// The signed-in user's queued and running requests. Admins can ask for `scope=all`.
async fn web_queue(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<QueueQuery>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "Sign in to view the queue."),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let snapshot = crate::model_runtime::queue_status(
        &state.db,
        &state.runtime,
        auth.user_id,
        &auth.role,
        query.scope.as_deref(),
    )
    .await;
    Json(snapshot).into_response()
}

async fn web_server_state(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    match authorize(&state.db, &headers) {
        Ok(Some(_auth)) => {
            let models = state.runtime.statuses().await;
            Json(json!({ "server": state.server.status(), "loaded_models": models }))
                .into_response()
        }
        Ok(None) => api_error(
            StatusCode::UNAUTHORIZED,
            "Enter a valid API key to view server model state.",
        ),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_admin_start_server(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    let status = state.server.start_api();
    Json(json!({ "server": status })).into_response()
}

async fn web_admin_stop_server(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    let status = state.server.stop();
    crate::server_link::withdraw(state.db.data_dir());
    Json(json!({ "server": status })).into_response()
}

async fn web_models(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    match authorize(&state.db, &headers) {
        Ok(Some(_auth)) => {
            let mut models = match state.db.list_models() {
                Ok(models) => models,
                Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
            };
            for model in &mut models {
                crate::model_info::describe_files(model);
            }
            let loaded_models = state.runtime.statuses().await;
            Json(json!({ "models": models, "loaded_models": loaded_models })).into_response()
        }
        Ok(None) => api_error(
            StatusCode::UNAUTHORIZED,
            "Enter a valid API key to view local models.",
        ),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_admin_load_model(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebLoadModelRequest>,
) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    match state
        .runtime
        .load_model(
            &state.db,
            payload.model_id,
            payload.context_length,
            payload.n_threads,
            payload.load_settings,
        )
        .await
    {
        Ok(statuses) => Json(json!({ "loaded_models": statuses })).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

async fn web_admin_model_logs(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    Json(json!({ "lines": state.runtime.logs().await })).into_response()
}

async fn web_admin_clear_model_logs(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    state.runtime.clear_logs().await;
    Json(json!({})).into_response()
}

async fn web_admin_eject_model(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebEjectModelRequest>,
) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    match state.runtime.eject_model(payload.model_name).await {
        Ok(statuses) => Json(json!({ "loaded_models": statuses })).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

/// The download queue, for the CLIs.
async fn web_admin_downloads(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    match require_web_admin(&state.db, &headers) {
        Ok(_) => Json(state.runtime.downloads.list()).into_response(),
        Err(response) => response,
    }
}

async fn web_admin_queue_download(State(state): State<ApiState>, headers: HeaderMap, Json(payload): Json<crate::model_downloads::DownloadRequest>) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    match state.runtime.downloads.add(&state.db, payload).await {
        Ok(job) => Json(job).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

#[derive(Deserialize)]
struct CancelDownloadRequest {
    id: i64,
}

async fn web_admin_cancel_download(State(state): State<ApiState>, headers: HeaderMap, Json(payload): Json<CancelDownloadRequest>) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    match state.runtime.downloads.cancel(payload.id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

async fn web_admin_clear_downloads(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    state.runtime.downloads.clear();
    Json(json!({ "ok": true })).into_response()
}

async fn web_admin_delete_model(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebDeleteModelRequest>,
) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    if let Err(err) = state.runtime.eject_model_id(payload.model_id).await {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err);
    }
    match state.db.delete_model(payload.model_id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_chat_groups(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to view chat groups.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };

    let user_dir = match web_user_session_dir(&state, auth.user_id) {
        Ok(dir) => dir,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    if let Err(err) = fs::create_dir_all(&user_dir) {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string());
    }
    let mut groups = Vec::new();
    let entries = match fs::read_dir(&user_dir) {
        Ok(entries) => entries,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    for entry in entries.flatten() {
        if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let metadata_path = entry.path().join("group.json");
        if metadata_path.exists() {
            if let Ok(json) = fs::read_to_string(metadata_path) {
                if let Ok(group) = serde_json::from_str::<ChatGroupRecord>(&json) {
                    groups.push(group);
                }
            }
        }
    }
    groups.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Json(groups).into_response()
}

async fn web_create_chat_group(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebCreateChatGroupRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to create chat groups.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let name = payload.name.trim();
    if name.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Group name is required.");
    }
    let user_dir = match web_user_session_dir(&state, auth.user_id) {
        Ok(dir) => dir,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    if let Err(err) = fs::create_dir_all(&user_dir) {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string());
    }
    let base = sanitize_storage_id(name, "group");
    let mut id = base.clone();
    for index in 2.. {
        if !user_dir.join(&id).exists() {
            break;
        }
        id = format!("{base}-{index}");
    }
    let group = ChatGroupRecord {
        id: id.clone(),
        name: name.to_string(),
    };
    match write_web_group_metadata(&user_dir.join(id), &group) {
        Ok(()) => Json(group).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_delete_chat_group(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebDeleteChatGroupRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to delete chat groups.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let dir = match web_group_dir(&state, auth.user_id, &payload.group_id) {
        Ok(dir) => dir,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    if dir.exists() {
        if let Err(err) = fs::remove_dir_all(dir) {
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string());
        }
    }
    Json(json!({ "ok": true })).into_response()
}

async fn web_chat_sessions(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<WebChatSessionsQuery>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to view chat sessions.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let group_id = query.group_id.unwrap_or_default();
    if group_id.trim().is_empty() {
        if let Err(err) = web_migrate_legacy_ungrouped_sessions(&state, auth.user_id) {
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err);
        }
    }
    let dir = match web_group_dir(&state, auth.user_id, &group_id) {
        Ok(dir) => dir,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    match crate::chat_store::list(&dir) {
        Ok(sessions) => Json(sessions).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_chat_messages(State(state): State<ApiState>, headers: HeaderMap, Query(query): Query<WebChatMessagesQuery>) -> Response {
    let path = match web_chat_file(&state, &headers, &query.group_id, &query.session_id) {
        Ok(path) => path,
        Err(response) => return response,
    };
    match crate::chat_store::load(&path, query.before, query.limit) {
        Ok(page) => Json(page).into_response(),
        Err(err) => api_error(StatusCode::NOT_FOUND, &err),
    }
}

async fn web_append_chat_message(State(state): State<ApiState>, headers: HeaderMap, Json(payload): Json<WebAppendChatMessageRequest>) -> Response {
    let path = match web_chat_file(&state, &headers, &payload.group_id, &payload.session_id) {
        Ok(path) => path,
        Err(response) => return response,
    };
    match crate::chat_store::append(&path, payload.message, payload.updated_at) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_save_chat_session(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebSaveChatSessionRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to save chat sessions.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    if payload.session.meta.id.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Session id is required.");
    }
    if payload.group_id.trim().is_empty() {
        if let Err(err) = web_migrate_legacy_ungrouped_sessions(&state, auth.user_id) {
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err);
        }
    }
    let dir = match web_group_dir(&state, auth.user_id, &payload.group_id) {
        Ok(dir) => dir,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let file_name = format!(
        "{}.json",
        sanitize_storage_id(&payload.session.meta.id, "session")
    );
    match crate::chat_store::save(&dir.join(file_name), payload.session) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_delete_chat_session(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebDeleteChatSessionRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to delete chat sessions.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let dir = match web_group_dir(&state, auth.user_id, &payload.group_id) {
        Ok(dir) => dir,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let file_name = format!(
        "{}.json",
        sanitize_storage_id(&payload.session_id, "session")
    );
    let path = dir.join(file_name);
    let _ = fs::remove_file(&path);
    let _ = crate::chat_files::delete(&path);
    Json(json!({ "ok": true })).into_response()
}

/// The JSON file of one of the signed-in user's chats.
fn web_chat_file(state: &ApiState, headers: &HeaderMap, group_id: &str, session_id: &str) -> Result<PathBuf, Response> {
    let auth = authorize(&state.db, headers)
        .map_err(|err| api_error(StatusCode::INTERNAL_SERVER_ERROR, &err))?
        .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "Enter a valid API key to use chats."))?;
    let dir = web_group_dir(state, auth.user_id, group_id).map_err(|err| api_error(StatusCode::INTERNAL_SERVER_ERROR, &err))?;
    Ok(dir.join(format!("{}.json", sanitize_storage_id(session_id, "session"))))
}

async fn web_save_chat_attachment(State(state): State<ApiState>, headers: HeaderMap, Json(payload): Json<WebSaveChatAttachmentRequest>) -> Response {
    let chat = match web_chat_file(&state, &headers, &payload.group_id, &payload.session_id) {
        Ok(chat) => chat,
        Err(response) => return response,
    };
    match crate::chat_files::save(&chat, &payload.attachment) {
        Ok(file) => Json(file).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

async fn web_load_chat_attachment(State(state): State<ApiState>, headers: HeaderMap, Query(query): Query<WebChatAttachmentQuery>) -> Response {
    let chat = match web_chat_file(&state, &headers, &query.group_id, &query.session_id) {
        Ok(chat) => chat,
        Err(response) => return response,
    };
    match crate::chat_files::load(&chat, &query.file, query.mime.as_deref()) {
        Ok(content) => Json(content).into_response(),
        Err(err) => api_error(StatusCode::NOT_FOUND, &err),
    }
}

async fn web_update_profile(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebUpdateProfileRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to update your profile.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };

    let current = match state.db.get_user(auth.user_id) {
        Ok(user) => user,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let input = UpdateUserRequest {
        id: current.id,
        username: payload.username,
        display_name: payload.display_name,
        role: current.role,
        enabled: current.enabled,
        // Changed through `/web/change-password`, which asks for the current one.
        password: None,
    };
    match state.db.update_user(input) {
        Ok(user) => Json(user).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

async fn web_me(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "Invalid or missing API key."),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    match state.db.get_user(auth.user_id) {
        Ok(user) => Json(json!({ "user": user })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_logout(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Ok(Some(auth)) = authorize(&state.db, &headers) {
        let _ = state.db.delete_labeled_api_keys(auth.user_id, WEB_SESSION_LABEL);
    }
    Json(json!({ "ok": true })).into_response()
}

async fn web_api_keys(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to view profile API keys.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };

    match state.db.list_api_keys(Some(auth.user_id)) {
        Ok(keys) => {
            // Hide the internal "Web session" key from regular users.
            // Admins can see all keys via the admin panel.
            let visible: Vec<_> = keys
                .into_iter()
                .filter(|k| k.label != WEB_SESSION_LABEL && k.label != APP_SESSION_LABEL)
                .collect();
            Json(visible).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_create_api_key(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebCreateApiKeyRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to create profile API keys.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };

    let label = payload
        .label
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Web API key".into());
    match state.db.create_api_key(auth.user_id, label) {
        Ok(key) => Json(key).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_delete_api_key(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebDeleteApiKeyRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "Enter a valid API key to delete profile API keys.",
            )
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };

    match state.db.get_api_key(payload.key_id) {
        Ok(key) if key.user_id == auth.user_id => match state.db.delete_api_key(payload.key_id) {
            Ok(()) => Json(json!({ "ok": true })).into_response(),
            Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
        },
        Ok(_) => api_error(
            StatusCode::FORBIDDEN,
            "You can only delete your own API keys.",
        ),
        Err(_) => api_error(StatusCode::NOT_FOUND, "API key not found."),
    }
}

async fn web_admin_state(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    let auth = match require_web_admin(&state.db, &headers) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    let _ = auth;

    let users = match state.db.list_users() {
        Ok(users) => users,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let keys = match state.db.list_api_keys(None) {
        Ok(keys) => keys,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    Json(json!({ "users": users, "api_keys": keys })).into_response()
}

async fn web_admin_create_user(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<CreateUserRequest>,
) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    match state.db.create_user(payload) {
        Ok(user) => Json(user).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

async fn web_admin_update_user(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<UpdateUserRequest>,
) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    match state.db.update_user(payload) {
        Ok(user) => Json(user).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, &err),
    }
}

async fn web_admin_delete_user(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebAdminDeleteUserRequest>,
) -> Response {
    let auth = match require_web_admin(&state.db, &headers) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    if payload.user_id == auth.user_id {
        return api_error(
            StatusCode::BAD_REQUEST,
            "You cannot delete your own account.",
        );
    }
    match state.db.delete_user(payload.user_id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_admin_create_api_key(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebAdminCreateApiKeyRequest>,
) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    let label = payload
        .label
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Admin-created key".into());
    match state.db.create_api_key(payload.user_id, label) {
        Ok(key) => Json(key).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn web_admin_delete_api_key(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebDeleteApiKeyRequest>,
) -> Response {
    if let Err(response) = require_web_admin(&state.db, &headers) {
        return response;
    }
    match state.db.delete_api_key(payload.key_id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

/// One entry of `GET /v1/models`: OpenAI's four fields, then LLMeter's own.
#[derive(Debug, Serialize)]
struct OpenAiModel<'a> {
    id: String,
    object: &'static str,
    created: i64,
    owned_by: &'static str,
    #[serde(flatten)]
    info: Option<&'a crate::model_info::ModelInfo>,
}

async fn list_models(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(resp) = require_api_server_running(&state.server) {
        return resp;
    }
    match api_auth(&state.db, &headers) {
        Ok(auth) => {
            state.runtime.push_log(format!(
                "> GET /v1/models  key={}",
                auth.api_key_prefix
            )).await;
            let loaded = state.runtime.statuses().await;
            let infos = state.runtime.model_infos().await;
            let mut models = Vec::new();
            for status in loaded.into_iter().filter(|status| status.loaded) {
                let Some(name) = status.model_name else {
                    continue;
                };
                let Some(model_id) = status.model_id else {
                    continue;
                };
                match state.db.get_model_by_id(model_id) {
                    Ok(Some(mut model)) => {
                        model.name = name;
                        models.push(model);
                    }
                    Ok(None) => {}
                    Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
                }
            }
            let model_ids: Vec<_> = models.iter().map(|m| m.name.as_str()).collect();
            state.runtime.push_log(format!(
                "< 200 OK  {} model(s): {}",
                model_ids.len(),
                if model_ids.is_empty() { "none".into() } else { model_ids.join(", ") }
            )).await;
            Json(json!({
                "object": "list",
                "data": models.into_iter().map(|model| OpenAiModel {
                    info: infos.get(&model.name),
                    id: model.name,
                    object: "model",
                    created: model.created_at,
                    owned_by: "local",
                }).collect::<Vec<_>>()
            }))
            .into_response()
        }
        Err(resp) => resp,
    }
}

/// `POST /v1/chat/completions` body: the request forwarded to the model, plus the
/// OpenAI streaming switches that LLMeter handles itself.
#[derive(Debug, Deserialize)]
struct OpenAiChatBody {
    #[serde(flatten)]
    request: ChatCompletionRequest,
    #[serde(default)]
    stream: Option<bool>,
    #[serde(default)]
    stream_options: Option<serde_json::Value>,
}

async fn chat_completions(
    State(state): State<ApiState>,
    headers: HeaderMap,
    payload: Result<Json<OpenAiChatBody>, JsonRejection>,
) -> Response {
    if let Err(resp) = require_api_server_running(&state.server) {
        return resp;
    }
    let auth = match api_auth(&state.db, &headers) {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let (payload, stream, include_usage) = match payload {
        Ok(Json(body)) => {
            let include_usage = body
                .stream_options
                .as_ref()
                .and_then(|options| options["include_usage"].as_bool())
                .unwrap_or(false);
            let mut request = body.request;
            request.fold_developer_messages();
            (request, body.stream == Some(true), include_usage)
        }
        Err(err) => {
            let message = format!("Invalid chat completions request body: {err}");
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/chat/completions".into(),
                model: None,
                input_text: String::new(),
                output_text: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                status_code: 400,
                error_message: Some(message.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            return api_error(StatusCode::BAD_REQUEST, &message);
        }
    };

    let model = payload.model.clone();
    let last_user = payload
        .messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| truncate(&m.content.to_log_text(), 120))
        .unwrap_or_default();
    state
        .runtime
        .push_log(format!(
            "> POST /v1/chat/completions  key={}  model=\"{}\"  messages={}  input=\"{}\"",
            auth.api_key_prefix,
            model,
            payload.messages.len(),
            last_user
        ))
        .await;
    let input_text = payload
        .messages
        .iter()
        .map(|msg| format!("{}: {}", msg.role, msg.content.to_log_text()))
        .collect::<Vec<_>>()
        .join("\n");
    if stream {
        return openai_stream(state, auth, payload, input_text, include_usage).await;
    }
    let result = run_chat(&state.db, &state.runtime, payload, &TaskOwner::new(auth.user_id, auth.api_key_prefix.clone(), "/v1/chat/completions")).await;
    match result {
        Ok(result) => {
            state
                .runtime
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
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/chat/completions".into(),
                model: Some(model),
                input_text: result.input_text.clone(),
                output_text: result.log_output(),
                input_tokens: result.input_tokens,
                output_tokens: result.output_tokens,
                status_code: 200,
                error_message: None,
                created_at: now_ts(),
                cached_tokens: result.cached_tokens,
                tokens_per_second: result.tokens_per_second,
            });
            Json(openai_reply(&result.response, &result.thinking)).into_response()
        }
        Err(err) => {
            state
                .runtime
                .push_log(format!("< {} ERROR  {}", chat_error_status(&err).as_u16(), truncate(&err, 160)))
                .await;
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/chat/completions".into(),
                model: Some(model),
                input_text: input_text.clone(),
                output_text: String::new(),
                input_tokens: token_estimate(&input_text),
                output_tokens: 0,
                status_code: chat_error_status(&err).as_u16() as i64,
                error_message: Some(err.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            api_error(chat_error_status(&err), &err)
        }
    }
}

/// One message from a streaming request's worker task to its HTTP response.
enum StreamMsg {
    /// Ready-to-send SSE text.
    Data(String),
    /// The request failed before anything was streamed; answer with a normal JSON error.
    Error(String),
}

/// Turn a worker's messages into a response. Waits for the first message so a request that
/// fails before generating (unknown model, bad parameters) still gets a JSON error with a
/// 4xx status; after that the response is an SSE stream. If the client disconnects, `rx`
/// is dropped and the worker sees its sender close.
async fn sse_after_first(mut rx: tokio::sync::mpsc::UnboundedReceiver<StreamMsg>) -> Response {
    let first = match rx.recv().await {
        Some(StreamMsg::Data(first)) => first,
        Some(StreamMsg::Error(err)) => return api_error(chat_error_status(&err), &err),
        None => {
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, "The stream ended unexpectedly.")
        }
    };
    let rest = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await? {
                StreamMsg::Data(data) => return Some((Ok::<_, std::convert::Infallible>(data), rx)),
                StreamMsg::Error(_) => continue,
            }
        }
    });
    let body = axum::body::Body::from_stream(futures_util::StreamExt::chain(
        futures_util::stream::once(async move { Ok::<_, std::convert::Infallible>(first) }),
        rest,
    ));
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        body,
    )
        .into_response()
}

/// HTTP status for a failed chat request: 429 at a usage limit or a full queue, 503 when the
/// request waited too long for a slot, 400 otherwise.
fn chat_error_status(err: &str) -> StatusCode {
    if err.starts_with(crate::model_runtime::QUEUE_FULL_ERROR) || err.starts_with(crate::limits::LIMIT_ERROR) {
        StatusCode::TOO_MANY_REQUESTS
    } else if err.starts_with(crate::model_runtime::QUEUE_TIMEOUT_ERROR) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_REQUEST
    }
}

/// Write one public API request to the request log.
#[allow(clippy::too_many_arguments)]
fn log_api_request(
    db: &Db,
    auth: &AuthContext,
    endpoint: &str,
    model: &str,
    input_text: String,
    output_text: String,
    input_tokens: i64,
    output_tokens: i64,
    status_code: i64,
    error_message: Option<String>,
) {
    log_api_request_with_metrics(
        db, auth, endpoint, model, input_text, output_text, input_tokens, output_tokens,
        status_code, error_message, (None, None),
    );
}

/// `log_api_request` for a finished reply: also records cached prompt tokens and tokens/s.
#[allow(clippy::too_many_arguments)]
fn log_api_request_with_metrics(
    db: &Db,
    auth: &AuthContext,
    endpoint: &str,
    model: &str,
    input_text: String,
    output_text: String,
    input_tokens: i64,
    output_tokens: i64,
    status_code: i64,
    error_message: Option<String>,
    metrics: (Option<i64>, Option<f64>),
) {
    let _ = db.add_log(&RequestLogRecord {
        id: 0,
        user_id: auth.user_id,
        display_name: None,
        username: None,
        api_key_prefix: auth.api_key_prefix.clone(),
        endpoint: endpoint.into(),
        model: Some(model.to_string()),
        input_text,
        output_text,
        input_tokens,
        output_tokens,
        status_code,
        error_message,
        created_at: now_ts(),
        cached_tokens: metrics.0,
        tokens_per_second: metrics.1,
    });
}

fn ok_log_line(result: &crate::inference::InferenceResult) -> String {
    format!(
        "< 200 OK  in={} out={} total={} cached={}  {}ms  {:.1} tok/s",
        result.input_tokens,
        result.output_tokens,
        result.input_tokens + result.output_tokens,
        result.cached_tokens.map_or_else(|| "-".to_string(), |n| n.to_string()),
        result.time_ms,
        result.speed()
    )
}

/// The status logged when the client hangs up before the reply is finished (nginx's
/// "client closed request").
const CLIENT_CLOSED_STATUS: i64 = 499;

/// A non-streaming reply with the model's thinking as `reasoning_content`, as in the stream.
fn openai_reply(response: &ChatCompletionResponse, thinking: &str) -> serde_json::Value {
    let mut reply = json!(response);
    if let Some(message) = reply["choices"].get_mut(0).map(|choice| &mut choice["message"]).filter(|_| !thinking.is_empty()) {
        message["reasoning_content"] = json!(thinking);
    }
    reply
}

/// OpenAI `chat.completion.chunk` objects for a reply that was not streamed token by
/// token, so a streaming client still gets a valid stream.
fn openai_chunks_from_response(
    response: &ChatCompletionResponse,
    include_usage: bool,
) -> Vec<serde_json::Value> {
    let choice = response.choices.first();
    let mut delta = json!({
        "role": "assistant",
        "content": choice.map(|c| c.message.content.to_log_text()).unwrap_or_default(),
    });
    if let Some(calls) = choice.and_then(|c| c.message.tool_calls.as_ref()) {
        let calls: Vec<serde_json::Value> = calls
            .iter()
            .enumerate()
            .map(|(index, call)| {
                let mut call = call.clone();
                call["index"] = json!(index);
                call
            })
            .collect();
        delta["tool_calls"] = json!(calls);
    }
    let base = |choices: serde_json::Value| {
        json!({
            "id": response.id,
            "object": "chat.completion.chunk",
            "created": response.created,
            "model": response.model,
            "choices": choices,
        })
    };
    let mut chunks = vec![base(json!([{
        "index": 0,
        "delta": delta,
        "finish_reason": choice.and_then(|c| c.finish_reason.clone()).unwrap_or_else(|| "stop".into()),
    }]))];
    if include_usage {
        let mut usage_chunk = base(json!([]));
        usage_chunk["usage"] = json!(response.usage);
        chunks.push(usage_chunk);
    }
    chunks
}

/// Streaming `POST /v1/chat/completions` (`"stream": true`): forwards the model's
/// `chat.completion.chunk`s as they arrive and ends with `data: [DONE]`. The usage chunk is
/// sent only when the client asked for it with `stream_options.include_usage`.
async fn openai_stream(
    state: ApiState,
    auth: AuthContext,
    request: ChatCompletionRequest,
    input_text: String,
    include_usage: bool,
) -> Response {
    const ENDPOINT: &str = "/v1/chat/completions";
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<StreamMsg>();
    tokio::spawn(async move {
        let model = request.model.clone();
        let owner = TaskOwner::new(auth.user_id, auth.api_key_prefix.clone(), ENDPOINT);
        let sent = std::sync::atomic::AtomicBool::new(false);
        let partial = Mutex::new(PartialReply::default());
        let chunk_tx = tx.clone();
        let on_chunk = |chunk: &serde_json::Value| {
            partial.lock().unwrap().push(chunk);
            let usage_only = chunk["choices"].as_array().is_some_and(|c| c.is_empty());
            if usage_only && !include_usage {
                return;
            }
            let mut chunk = chunk.clone();
            if !include_usage {
                if let Some(object) = chunk.as_object_mut() {
                    object.remove("usage");
                }
            }
            sent.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = chunk_tx.send(StreamMsg::Data(sse_event(chunk)));
        };
        let outcome = tokio::select! {
            result = run_chat_with(&state.db, &state.runtime, request, &owner, None, Some(&on_chunk), false) => Some(result),
            _ = tx.closed() => None,
        };
        let sent = sent.load(std::sync::atomic::Ordering::SeqCst);
        match outcome {
            Some(Ok(result)) => {
                if !sent {
                    for chunk in openai_chunks_from_response(&result.response, include_usage) {
                        let _ = tx.send(StreamMsg::Data(sse_event(chunk)));
                    }
                }
                let _ = tx.send(StreamMsg::Data("data: [DONE]\n\n".into()));
                state
                    .runtime
                    .push_log(ok_log_line(&result))
                    .await;
                log_api_request_with_metrics(
                    &state.db, &auth, ENDPOINT, &model, result.input_text.clone(), result.log_output(),
                    result.input_tokens, result.output_tokens, 200, None,
                    (result.cached_tokens, result.tokens_per_second),
                );
            }
            Some(Err(err)) => {
                if sent {
                    let _ = tx.send(StreamMsg::Data(sse_event(json!({
                        "error": { "message": err, "type": "server_error" }
                    }))));
                    let _ = tx.send(StreamMsg::Data("data: [DONE]\n\n".into()));
                } else {
                    let _ = tx.send(StreamMsg::Error(err.clone()));
                }
                state.runtime.push_log(format!("< {} ERROR  {}", chat_error_status(&err).as_u16(), truncate(&err, 160))).await;
                let partial = std::mem::take(&mut *partial.lock().unwrap());
                let (output, output_tokens) = (partial.log_output(), partial.output_tokens());
                log_api_request(
                    &state.db, &auth, ENDPOINT, &model, input_text.clone(), output,
                    token_estimate(&input_text), output_tokens, chat_error_status(&err).as_u16() as i64, Some(err),
                );
            }
            None => {
                state.runtime.push_log("< 499 client disconnected, generation stopped".into()).await;
                let partial = std::mem::take(&mut *partial.lock().unwrap());
                let (output, output_tokens) = (partial.log_output(), partial.output_tokens());
                log_api_request(
                    &state.db, &auth, ENDPOINT, &model, input_text.clone(), output,
                    token_estimate(&input_text), output_tokens, CLIENT_CLOSED_STATUS,
                    Some("Client disconnected before the reply finished.".into()),
                );
            }
        }
    });
    sse_after_first(rx).await
}

#[derive(Debug, Deserialize)]
struct AnthropicMessagesRequest {
    model: String,
    max_tokens: Option<u32>,
    messages: Vec<AnthropicRequestMessage>,
    system: Option<serde_json::Value>,
    temperature: Option<f32>,
    stream: Option<bool>,
    top_p: Option<f32>,
    top_k: Option<u32>,
    tools: Option<Vec<serde_json::Value>>,
    tool_choice: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct EmbeddingsRequest {
    model: String,
    #[serde(default)]
    input: serde_json::Value,
}

fn embeddings_input_text(input: &serde_json::Value) -> String {
    match input {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

async fn embeddings(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = require_api_server_running(&state.server) {
        return resp;
    }
    let auth = match api_auth(&state.db, &headers) {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let (model, input_text) = match serde_json::from_slice::<EmbeddingsRequest>(&body) {
        Ok(req) => {
            let text = embeddings_input_text(&req.input);
            (req.model, text)
        }
        Err(err) => {
            let message = format!("Invalid embeddings request: {err}");
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/embeddings".into(),
                model: None,
                input_text: String::new(),
                output_text: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                status_code: 400,
                error_message: Some(message.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            return api_error(StatusCode::BAD_REQUEST, &message);
        }
    };

    state
        .runtime
        .push_log(format!(
            "> POST /v1/embeddings  key={}  model=\"{}\"",
            auth.api_key_prefix, model
        ))
        .await;

    let endpoint = match state.runtime.embeddings_endpoint_for(&model).await {
        Ok(url) => url,
        Err(err) => {
            state.runtime.push_log(format!("< 400 ERROR  {err}")).await;
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/embeddings".into(),
                model: Some(model),
                input_text: String::new(),
                output_text: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                status_code: 400,
                error_message: Some(err.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            return api_error(StatusCode::BAD_REQUEST, &err);
        }
    };

    let owner = TaskOwner::new(auth.user_id, auth.api_key_prefix.clone(), "/v1/embeddings");
    let slot = match crate::limits::admit(&state.db, &state.runtime, &owner) {
        Ok(()) => state.runtime.acquire_slot(&model, &owner, state.db.get_settings().map(|s| s.queue_limits()).unwrap_or_default()).await,
        Err(err) => Err(err),
    };
    let _slot = match slot {
        Ok(slot) => slot,
        Err(err) => {
            let status = chat_error_status(&err);
            state.runtime.push_log(format!("< {} ERROR  {err}", status.as_u16())).await;
            log_api_request(
                &state.db, &auth, "/v1/embeddings", &model, String::new(), String::new(),
                0, 0, status.as_u16() as i64, Some(err.clone()),
            );
            return api_error(status, &err);
        }
    };
    let response = match state.client
        .post(&endpoint)
        .header("Content-Type", "application/json")
        .body(body.to_vec())
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            let msg = format!("Failed to call the model process: {err}");
            state.runtime.push_log(format!("< 500 ERROR  {msg}")).await;
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/embeddings".into(),
                model: Some(model.clone()),
                input_text: String::new(),
                output_text: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                status_code: 500,
                error_message: Some(msg.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, &msg);
        }
    };

    let status = response.status();
    let resp_body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let err_msg = truncate(&resp_body, 500);
        state
            .runtime
            .push_log(format!("< {} ERROR  {}", status.as_u16(), truncate(&resp_body, 120)))
            .await;
        let _ = state.db.add_log(&RequestLogRecord {
            id: 0,
            user_id: auth.user_id,
            display_name: None,
            username: None,
            api_key_prefix: auth.api_key_prefix,
            endpoint: "/v1/embeddings".into(),
            model: Some(model.clone()),
            input_text: String::new(),
            output_text: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            status_code: status.as_u16() as i64,
            error_message: Some(err_msg),
            created_at: now_ts(),
            cached_tokens: None,
            tokens_per_second: None,
        });
        return (
            StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            resp_body,
        )
            .into_response();
    }

    // Prefer llama-server's usage.prompt_tokens; fall back to estimate.
    let input_tokens = serde_json::from_str::<serde_json::Value>(&resp_body)
        .ok()
        .and_then(|v| v["usage"]["prompt_tokens"].as_i64())
        .unwrap_or_else(|| token_estimate(&input_text));
    state
        .runtime
        .push_log(format!(
            "< 200 OK  /v1/embeddings  model=\"{model}\"  in={input_tokens}"
        ))
        .await;
    let _ = state.db.add_log(&RequestLogRecord {
        id: 0,
        user_id: auth.user_id,
        display_name: None,
        username: None,
        api_key_prefix: auth.api_key_prefix,
        endpoint: "/v1/embeddings".into(),
        model: Some(model),
        input_text,
        output_text: String::new(),
        input_tokens,
        output_tokens: 0,
        status_code: 200,
        error_message: None,
        created_at: now_ts(),
        cached_tokens: None,
        tokens_per_second: None,
    });
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        resp_body,
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct AnthropicRequestMessage {
    role: String,
    content: serde_json::Value,
}

async fn anthropic_messages(
    State(state): State<ApiState>,
    headers: HeaderMap,
    payload: Result<Json<AnthropicMessagesRequest>, JsonRejection>,
) -> Response {
    if let Err(resp) = require_api_server_running(&state.server) {
        return resp;
    }
    let auth = match api_auth(&state.db, &headers) {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let payload = match payload {
        Ok(Json(payload)) => payload,
        Err(err) => {
            let message = format!("Invalid Anthropic messages request body: {err}");
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/messages".into(),
                model: None,
                input_text: String::new(),
                output_text: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                status_code: 400,
                error_message: Some(message.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            return api_error(StatusCode::BAD_REQUEST, &message);
        }
    };

    let model = payload.model.clone();
    // Chat templates (Qwen3 among others) reject a system message anywhere but index 0, and
    // Anthropic clients may send system blocks inside `messages`. Fold them all into one leading turn.
    let mut system_texts: Vec<String> = Vec::new();
    if let Some(system) = &payload.system {
        let content = anthropic_content_to_text(system);
        if !content.trim().is_empty() {
            system_texts.push(content);
        }
    }
    let reads_images = state.runtime.reads_images(&model).await;
    let mut messages = Vec::new();
    for message in &payload.messages {
        if message.role == "system" || message.role == "developer" {
            let content = anthropic_content_to_text(&message.content);
            if !content.trim().is_empty() {
                system_texts.push(content);
            }
            continue;
        }
        anthropic_message_to_openai(&message.role, &message.content, reads_images, &mut messages);
    }
    if !system_texts.is_empty() {
        messages.insert(
            0,
            ChatMessage::new("system", ChatMessageContent::text(system_texts.join("\n\n"))),
        );
    }

    let input_text = messages
        .iter()
        .map(|msg| format!("{}: {}", msg.role, msg.content.to_log_text()))
        .collect::<Vec<_>>()
        .join("\n");

    state
        .runtime
        .push_log(format!(
            "> POST /v1/messages  key={}  model=\"{}\"  messages={}",
            auth.api_key_prefix,
            model,
            messages.len()
        ))
        .await;

    let completion_request = ChatCompletionRequest {
        model: model.clone(),
        messages,
        temperature: payload.temperature,
        max_tokens: payload.max_tokens,
        top_p: payload.top_p,
        top_k: payload.top_k,
        min_p: None,
        repeat_penalty: None,
        presence_penalty: None,
        stop: None,
        reasoning_effort: None,
        tools: payload
            .tools
            .as_deref()
            .map(anthropic_tools_to_openai)
            .filter(|tools| !tools.is_empty()),
        tool_choice: payload
            .tool_choice
            .as_ref()
            .and_then(anthropic_tool_choice_to_openai),
        parallel_tool_calls: None,
    };

    if payload.stream == Some(true) {
        return anthropic_stream(state, auth, completion_request, input_text).await;
    }

    match run_chat(&state.db, &state.runtime, completion_request, &TaskOwner::new(auth.user_id, auth.api_key_prefix.clone(), "/v1/messages")).await {
        Ok(result) => {
            state
                .runtime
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
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/messages".into(),
                model: Some(model.clone()),
                input_text: result.input_text.clone(),
                output_text: result.log_output(),
                input_tokens: result.input_tokens,
                output_tokens: result.output_tokens,
                status_code: 200,
                error_message: None,
                created_at: now_ts(),
                cached_tokens: result.cached_tokens,
                tokens_per_second: result.tokens_per_second,
            });
            let (tool_blocks, stop_reason) = anthropic_tool_blocks(&result.response);
            {
                let mut content = Vec::new();
                if only_thought(&result.output_text, &tool_blocks, &result.thinking) {
                    content.push(json!({ "type": "thinking", "thinking": result.thinking, "signature": "" }));
                } else if !result.output_text.is_empty() || tool_blocks.is_empty() {
                    content.push(json!({ "type": "text", "text": result.output_text }));
                }
                content.extend(tool_blocks.iter().cloned());
                Json(json!({
                    "id": result.response.id,
                    "type": "message",
                    "role": "assistant",
                    "model": model,
                    "content": content,
                    "stop_reason": stop_reason,
                    "stop_sequence": null,
                    "usage": {
                        "input_tokens": result.input_tokens,
                        "output_tokens": result.output_tokens
                    }
                }))
                .into_response()
            }
        }
        Err(err) => {
            state
                .runtime
                .push_log(format!("< {} ERROR  {}", chat_error_status(&err).as_u16(), truncate(&err, 160)))
                .await;
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/v1/messages".into(),
                model: Some(model),
                input_text: input_text.clone(),
                output_text: String::new(),
                input_tokens: token_estimate(&input_text),
                output_tokens: 0,
                status_code: chat_error_status(&err).as_u16() as i64,
                error_message: Some(err.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            api_error(chat_error_status(&err), &err)
        }
    }
}

fn anthropic_content_to_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                serde_json::Value::String(text) => Some(text.clone()),
                serde_json::Value::Object(map) => map
                    .get("text")
                    .and_then(|text| text.as_str())
                    .map(String::from)
                    .or_else(|| {
                        map.get("content")
                            .map(anthropic_content_to_text)
                            .filter(|text| !text.is_empty())
                    }),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        serde_json::Value::Object(map) => map
            .get("text")
            .and_then(|text| text.as_str())
            .map(String::from)
            .or_else(|| map.get("content").map(anthropic_content_to_text))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Anthropic tool schemas (`{name, description, input_schema}`) become OpenAI function
/// schemas (`{type: "function", function: {name, description, parameters}}`).
fn anthropic_tools_to_openai(tools: &[serde_json::Value]) -> Vec<serde_json::Value> {
    tools
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name").and_then(|value| value.as_str())?;
            let mut function = json!({ "name": name });
            if let Some(description) = tool.get("description") {
                function["description"] = description.clone();
            }
            function["parameters"] = tool
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            Some(json!({ "type": "function", "function": function }))
        })
        .collect()
}

/// Anthropic `tool_choice` → OpenAI. Anthropic's `any` ("call some tool") is OpenAI's
/// `required`; an unrecognized shape is dropped so llama-server keeps its default.
fn anthropic_tool_choice_to_openai(choice: &serde_json::Value) -> Option<serde_json::Value> {
    match choice.get("type").and_then(|value| value.as_str())? {
        "auto" => Some(json!("auto")),
        "any" => Some(json!("required")),
        "none" => Some(json!("none")),
        "tool" => choice
            .get("name")
            .and_then(|value| value.as_str())
            .map(|name| json!({ "type": "function", "function": { "name": name } })),
        _ => None,
    }
}

/// Split one Anthropic message into the OpenAI messages it maps to, appending them to `out`.
/// `tool_use` blocks become `tool_calls` on the assistant turn; each `tool_result` block
/// becomes its own `tool` message, which must lead so it stays adjacent to the calls it answers.
/// Images, also those in tool results, go in the user message after them, because chat
/// templates only expect text from a tool. A model that cannot read them gets a note instead.
fn anthropic_message_to_openai(
    role: &str,
    content: &serde_json::Value,
    reads_images: bool,
    out: &mut Vec<ChatMessage>,
) {
    let blocks = match content {
        serde_json::Value::Array(items) => items.as_slice(),
        other => {
            let text = anthropic_content_to_text(other);
            if !text.trim().is_empty() {
                out.push(ChatMessage::new(role, ChatMessageContent::text(text)));
            }
            return;
        }
    };

    // Images from tool results, then the message's own text and images in their order.
    let mut result_images: Vec<ChatContentPart> = Vec::new();
    let mut parts: Vec<ChatContentPart> = Vec::new();
    let mut tool_calls: Vec<serde_json::Value> = Vec::new();
    let mut tool_results: Vec<ChatMessage> = Vec::new();

    for block in blocks {
        match block.get("type").and_then(|value| value.as_str()) {
            Some("tool_use") => {
                let arguments = block.get("input").cloned().unwrap_or_else(|| json!({}));
                tool_calls.push(json!({
                    "id": block.get("id").and_then(|value| value.as_str()).unwrap_or_default(),
                    "type": "function",
                    "function": {
                        "name": block.get("name").and_then(|value| value.as_str()).unwrap_or_default(),
                        // OpenAI carries arguments as a JSON-encoded string, not an object.
                        "arguments": arguments.to_string(),
                    }
                }));
            }
            Some("tool_result") => {
                let mut lines = Vec::new();
                if block["is_error"] == true {
                    // OpenAI's tool messages have no error flag.
                    lines.push("[The tool call failed]".to_string());
                }
                lines.extend(block.get("content").map(anthropic_content_to_text).filter(|text| !text.is_empty()));
                for image in block["content"].as_array().into_iter().flatten().filter(|item| item["type"] == "image") {
                    match anthropic_image_to_openai(image).filter(|_| reads_images) {
                        Some(part) => {
                            lines.push("[Image returned by the tool: shown in the next message]".into());
                            result_images.push(part);
                        }
                        None => lines.push(IMAGE_NOT_READ.into()),
                    }
                }
                let mut message = ChatMessage::new("tool", ChatMessageContent::text(lines.join("\n")));
                message.tool_call_id = block
                    .get("tool_use_id")
                    .and_then(|value| value.as_str())
                    .map(String::from);
                tool_results.push(message);
            }
            Some("image") => parts.push(
                anthropic_image_to_openai(block).filter(|_| reads_images).unwrap_or_else(|| text_part(IMAGE_NOT_READ.into())),
            ),
            _ => {
                let text = anthropic_content_to_text(block);
                if !text.trim().is_empty() {
                    parts.push(text_part(text));
                }
            }
        }
    }

    out.append(&mut tool_results);
    if !result_images.is_empty() {
        result_images.insert(0, text_part("Images returned by the tool:".into()));
    }
    result_images.append(&mut parts);
    let parts = result_images;
    if !parts.is_empty() || !tool_calls.is_empty() {
        let content = if parts.iter().any(|part| part.image_url.is_some()) {
            ChatMessageContent::Parts(parts)
        } else {
            ChatMessageContent::text(parts.into_iter().filter_map(|part| part.text).collect::<Vec<_>>().join("\n"))
        };
        let mut message = ChatMessage::new(role, content);
        if !tool_calls.is_empty() {
            message.tool_calls = Some(tool_calls);
        }
        out.push(message);
    }
}

/// The same as Anthropic's limit for one request.
const MAX_CHAT_BODY_BYTES: usize = 32 * 1024 * 1024;

const IMAGE_NOT_READ: &str = "[Image left out: this model cannot read images]";

fn text_part(text: String) -> ChatContentPart {
    ChatContentPart { kind: "text".into(), text: Some(text), image_url: None }
}

/// Anthropic image block → OpenAI `image_url` part. `None` for sources that are neither
/// inline data nor a URL (uploaded files).
fn anthropic_image_to_openai(block: &serde_json::Value) -> Option<ChatContentPart> {
    let source = &block["source"];
    let url = match source["type"].as_str()? {
        "base64" => format!("data:{};base64,{}", source["media_type"].as_str()?, source["data"].as_str()?),
        "url" => source["url"].as_str()?.to_string(),
        _ => return None,
    };
    Some(ChatContentPart { kind: "image_url".into(), text: None, image_url: Some(ChatImageUrl { url }) })
}

/// The `tool_use` blocks and `stop_reason` of a reply. A reply cut off at its token limit is
/// `max_tokens`, and calls whose arguments were not finished are left out: with empty or
/// guessed input the client might run them.
fn anthropic_tool_blocks(response: &ChatCompletionResponse) -> (Vec<serde_json::Value>, &'static str) {
    let Some(choice) = response.choices.first() else { return (Vec::new(), "end_turn") };
    let mut calls = choice.message.tool_calls.clone().unwrap_or_default();
    let finished = matches!(choice.finish_reason.as_deref(), Some("stop" | "tool_calls"));
    if !finished {
        calls.retain(|call| match &call["function"]["arguments"] {
            serde_json::Value::String(raw) => serde_json::from_str::<serde_json::Value>(raw).is_ok_and(|v| v.is_object()),
            arguments => arguments.is_object(),
        });
    }
    let blocks = openai_tool_calls_to_anthropic(&calls);
    let stop_reason = match choice.finish_reason.as_deref() {
        Some("length") => "max_tokens",
        _ if blocks.is_empty() => "end_turn",
        _ => "tool_use",
    };
    (blocks, stop_reason)
}

/// OpenAI `tool_calls` → Anthropic `tool_use` content blocks. `arguments` arrives as a
/// JSON-encoded string; Anthropic's `input` is the decoded object.
fn openai_tool_calls_to_anthropic(tool_calls: &[serde_json::Value]) -> Vec<serde_json::Value> {
    tool_calls
        .iter()
        .enumerate()
        .filter_map(|(index, call)| {
            let function = call.get("function")?;
            let name = function.get("name").and_then(|value| value.as_str())?;
            let arguments = function.get("arguments");
            let input = arguments
                .and_then(|value| value.as_str())
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .or_else(|| arguments.filter(|value| value.is_object()).cloned())
                .unwrap_or_else(|| json!({}));
            // Clients match tool results by id, so synthesize one if llama-server omits it.
            let id = call
                .get("id")
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("toolu_{}_{index}", now_ts()));
            Some(json!({ "type": "tool_use", "id": id, "name": name, "input": input }))
        })
        .collect()
}

type AnthropicEvent = (&'static str, serde_json::Value);

fn anthropic_sse(events: &[AnthropicEvent]) -> String {
    events
        .iter()
        .map(|(event, data)| format!("event: {event}\ndata: {data}\n\n"))
        .collect()
}

fn anthropic_message_start(id: &str, model: &str, input_tokens: i64) -> AnthropicEvent {
    (
        "message_start",
        json!({
            "type": "message_start",
            "message": {
                "id": id,
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": { "input_tokens": input_tokens, "output_tokens": 0 }
            }
        }),
    )
}

fn anthropic_text_block_start(index: usize) -> AnthropicEvent {
    (
        "content_block_start",
        json!({
            "type": "content_block_start",
            "index": index,
            "content_block": { "type": "text", "text": "" }
        }),
    )
}

/// The reply ended before any text or tool call, usually at its token limit. Only then is the
/// thinking sent, as an Anthropic `thinking` block, so that the client does not get nothing.
fn only_thought(output_text: &str, tool_blocks: &[serde_json::Value], thinking: &str) -> bool {
    output_text.trim().is_empty() && tool_blocks.is_empty() && !thinking.is_empty()
}

fn anthropic_text_delta(index: usize, text: &str) -> AnthropicEvent {
    (
        "content_block_delta",
        json!({
            "type": "content_block_delta",
            "index": index,
            "delta": { "type": "text_delta", "text": text }
        }),
    )
}

/// Events after the streamed text: close the text block (or send the whole text when
/// nothing was streamed), then each tool_use block, then `message_delta` and `message_stop`.
fn anthropic_tail_events(
    text_already_open: bool,
    output_text: &str,
    thinking: &str,
    tool_blocks: &[serde_json::Value],
    stop_reason: &str,
    input_tokens: i64,
    output_tokens: i64,
) -> Vec<AnthropicEvent> {
    let mut events = Vec::new();
    let mut index = 0;
    if !text_already_open && only_thought(output_text, tool_blocks, thinking) {
        events.push((
            "content_block_start",
            json!({ "type": "content_block_start", "index": index, "content_block": { "type": "thinking", "thinking": "", "signature": "" } }),
        ));
        events.push((
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": index, "delta": { "type": "thinking_delta", "thinking": thinking } }),
        ));
        events.push(("content_block_stop", json!({ "type": "content_block_stop", "index": index })));
    } else if text_already_open || !output_text.is_empty() || tool_blocks.is_empty() {
        if !text_already_open {
            events.push(anthropic_text_block_start(index));
            events.push(anthropic_text_delta(index, output_text));
        }
        events.push((
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": index }),
        ));
        index += 1;
    }

    for block in tool_blocks {
        // A tool_use block opens with empty input; the arguments arrive as input_json_delta.
        events.push((
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": index,
                "content_block": {
                    "type": "tool_use",
                    "id": block.get("id").cloned().unwrap_or(json!("")),
                    "name": block.get("name").cloned().unwrap_or(json!("")),
                    "input": {}
                }
            }),
        ));
        events.push((
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": index,
                "delta": {
                    "type": "input_json_delta",
                    "partial_json": block.get("input").cloned().unwrap_or(json!({})).to_string()
                }
            }),
        ));
        events.push((
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": index }),
        ));
        index += 1;
    }

    events.push((
        "message_delta",
        json!({
            "type": "message_delta",
            "delta": {
                "stop_reason": stop_reason,
                "stop_sequence": null
            },
            "usage": { "input_tokens": input_tokens, "output_tokens": output_tokens }
        }),
    ));
    events.push(("message_stop", json!({ "type": "message_stop" })));
    events
}

/// Streaming `POST /v1/messages` (`"stream": true`): text is sent as `text_delta` events
/// while the model generates; tool calls follow as complete `tool_use` blocks at the end.
async fn anthropic_stream(
    state: ApiState,
    auth: AuthContext,
    request: ChatCompletionRequest,
    input_text: String,
) -> Response {
    use std::sync::atomic::{AtomicBool, Ordering};
    const ENDPOINT: &str = "/v1/messages";
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<StreamMsg>();
    tokio::spawn(async move {
        let model = request.model.clone();
        let owner = TaskOwner::new(auth.user_id, auth.api_key_prefix.clone(), ENDPOINT);
        let id = crate::auth::generate_secret("msg_");
        let text_open = AtomicBool::new(false);
        let partial = Mutex::new(PartialReply::default());
        let delta_tx = tx.clone();
        let on_delta = |delta: &str| {
            let mut events = Vec::new();
            if !text_open.swap(true, Ordering::SeqCst) {
                // The prompt size is only known at the end; message_delta repeats it.
                events.push(anthropic_message_start(&id, &model, 0));
                events.push(anthropic_text_block_start(0));
            }
            events.push(anthropic_text_delta(0, delta));
            let _ = delta_tx.send(StreamMsg::Data(anthropic_sse(&events)));
        };
        let on_chunk = |chunk: &serde_json::Value| partial.lock().unwrap().push(chunk);
        let outcome = tokio::select! {
            result = run_chat_with(&state.db, &state.runtime, request, &owner, Some(&on_delta), Some(&on_chunk), false) => Some(result),
            _ = tx.closed() => None,
        };
        let started = text_open.load(Ordering::SeqCst);
        match outcome {
            Some(Ok(result)) => {
                let (tool_blocks, stop_reason) = anthropic_tool_blocks(&result.response);
                let mut events = Vec::new();
                if !started {
                    events.push(anthropic_message_start(&id, &model, result.input_tokens));
                }
                events.extend(anthropic_tail_events(
                    started,
                    &result.output_text,
                    &result.thinking,
                    &tool_blocks,
                    stop_reason,
                    result.input_tokens,
                    result.output_tokens,
                ));
                let _ = tx.send(StreamMsg::Data(anthropic_sse(&events)));
                state
                    .runtime
                    .push_log(ok_log_line(&result))
                    .await;
                log_api_request_with_metrics(
                    &state.db, &auth, ENDPOINT, &model, result.input_text.clone(), result.log_output(),
                    result.input_tokens, result.output_tokens, 200, None,
                    (result.cached_tokens, result.tokens_per_second),
                );
            }
            Some(Err(err)) => {
                if started {
                    let _ = tx.send(StreamMsg::Data(anthropic_sse(&[(
                        "error",
                        json!({ "type": "error", "error": { "type": "api_error", "message": err } }),
                    )])));
                } else {
                    let _ = tx.send(StreamMsg::Error(err.clone()));
                }
                state.runtime.push_log(format!("< {} ERROR  {}", chat_error_status(&err).as_u16(), truncate(&err, 160))).await;
                let partial = std::mem::take(&mut *partial.lock().unwrap());
                let (output, output_tokens) = (partial.log_output(), partial.output_tokens());
                log_api_request(
                    &state.db, &auth, ENDPOINT, &model, input_text.clone(), output,
                    token_estimate(&input_text), output_tokens, chat_error_status(&err).as_u16() as i64, Some(err),
                );
            }
            None => {
                state.runtime.push_log("< 499 client disconnected, generation stopped".into()).await;
                let partial = std::mem::take(&mut *partial.lock().unwrap());
                let (output, output_tokens) = (partial.log_output(), partial.output_tokens());
                log_api_request(
                    &state.db, &auth, ENDPOINT, &model, input_text.clone(), output,
                    token_estimate(&input_text), output_tokens, CLIENT_CLOSED_STATUS,
                    Some("Client disconnected before the reply finished.".into()),
                );
            }
        }
    });
    sse_after_first(rx).await
}

#[derive(Debug, Deserialize)]
struct SimpleChatRequest {
    model: String,
    system_prompt: Option<String>,
    input: String,
}

async fn simple_chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    payload: Result<Json<SimpleChatRequest>, JsonRejection>,
) -> Response {
    if let Err(resp) = require_api_server_running(&state.server) {
        return resp;
    }
    let auth = match api_auth(&state.db, &headers) {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let payload = match payload {
        Ok(Json(payload)) => payload,
        Err(err) => {
            let message = format!("Invalid request body: {err}");
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/api/v1/chat".into(),
                model: None,
                input_text: String::new(),
                output_text: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                status_code: 400,
                error_message: Some(message.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            return api_error(StatusCode::BAD_REQUEST, &message);
        }
    };

    if payload.input.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "input must not be empty");
    }

    let model = payload.model.clone();
    state
        .runtime
        .push_log(format!(
            "> POST /api/v1/chat  key={}  model=\"{}\"  input=\"{}\"",
            auth.api_key_prefix,
            model,
            truncate(&payload.input, 120)
        ))
        .await;
    let mut messages: Vec<ChatMessage> = Vec::new();
    if let Some(ref system_prompt) = payload.system_prompt {
        if !system_prompt.trim().is_empty() {
            messages.push(ChatMessage::new(
                "system",
                ChatMessageContent::text(system_prompt.clone()),
            ));
        }
    }
    messages.push(ChatMessage::new(
        "user",
        ChatMessageContent::text(payload.input.clone()),
    ));

    let completion_request = ChatCompletionRequest {
        model: model.clone(),
        messages,
        temperature: None,
        max_tokens: None,
        top_p: None,
        top_k: None,
        min_p: None,
        repeat_penalty: None,
        presence_penalty: None,
        stop: None,
        reasoning_effort: None,
        tools: None,
        tool_choice: None,
        parallel_tool_calls: None,
    };

    match run_chat(&state.db, &state.runtime, completion_request, &TaskOwner::new(auth.user_id, auth.api_key_prefix.clone(), "/api/v1/chat")).await {
        Ok(result) => {
            state
                .runtime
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
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/api/v1/chat".into(),
                model: Some(model.clone()),
                input_text: result.input_text.clone(),
                output_text: result.log_output(),
                input_tokens: result.input_tokens,
                output_tokens: result.output_tokens,
                status_code: 200,
                error_message: None,
                created_at: now_ts(),
                cached_tokens: result.cached_tokens,
                tokens_per_second: result.tokens_per_second,
            });
            Json(json!({
                "model": model,
                "output": result.output_text,
                // All there is when the model used up its tokens before it answered.
                "thinking": result.thinking,
                "usage": {
                    "input_tokens": result.input_tokens,
                    "output_tokens": result.output_tokens,
                    "total_tokens": result.input_tokens + result.output_tokens
                }
            }))
            .into_response()
        }
        Err(err) => {
            state
                .runtime
                .push_log(format!("< {} ERROR  {}", chat_error_status(&err).as_u16(), truncate(&err, 160)))
                .await;
            let _ = state.db.add_log(&RequestLogRecord {
                id: 0,
                user_id: auth.user_id,
                display_name: None,
                username: None,
                api_key_prefix: auth.api_key_prefix,
                endpoint: "/api/v1/chat".into(),
                model: Some(model),
                input_text: payload.input,
                output_text: String::new(),
                input_tokens: 0,
                output_tokens: 0,
                status_code: chat_error_status(&err).as_u16() as i64,
                error_message: Some(err.clone()),
                created_at: now_ts(),
                cached_tokens: None,
                tokens_per_second: None,
            });
            api_error(chat_error_status(&err), &err)
        }
    }
}

#[derive(Debug, Deserialize)]
struct WebChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    params: Option<crate::types::InferenceParams>,
    request_id: Option<String>,
    /// The desktop app on this computer sent it. Only names the source in the request log.
    #[serde(default)]
    desktop: bool,
}

#[derive(Debug, Deserialize)]
struct WebChatCancelRequest {
    request_id: String,
}

fn sse_event(value: serde_json::Value) -> String {
    format!("data: {value}\n\n")
}

/// Streaming chat for the web UI. Sends Server-Sent Events: `delta` chunks while the model
/// generates, then one `done` (with the final result) or `error`.
async fn web_chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebChatRequest>,
) -> Response {
    let auth = match authorize(&state.db, &headers) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return api_error(StatusCode::UNAUTHORIZED, "Sign in to chat.")
        }
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    };
    let request_id = payload
        .request_id
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| crate::auth::generate_secret("chat"));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (db, runtime) = (state.db.clone(), state.runtime.clone());
    let chat_id = request_id.clone();
    tokio::spawn(async move {
        let delta_tx = tx.clone();
        let cancel_runtime = runtime.clone();
        let cancel_id = chat_id.clone();
        let stop_id = chat_id.clone();
        let on_delta = move |delta: &str| {
            // The browser went away (tab closed, connection dropped): stop generating.
            if delta_tx.send(sse_event(json!({ "type": "delta", "delta": delta }))).is_err() {
                cancel_runtime.cancel_chat(&cancel_id);
            }
        };
        let reply = crate::chat_service::run_app_chat(
            &db,
            &runtime,
            crate::chat_service::AppChatRequest {
                user_id: auth.user_id,
                model: payload.model,
                messages: payload.messages,
                params: payload.params,
                request_id: Some(chat_id),
                source: if payload.desktop { "desktop" } else { "web" },
            },
            &on_delta,
        );
        tokio::pin!(reply);
        let result = tokio::select! {
            result = &mut reply => result,
            // Also before the first word, while the model is still reading or thinking.
            () = tx.closed() => {
                runtime.cancel_chat(&stop_id);
                reply.await
            }
        };
        let _ = tx.send(sse_event(match result {
            Ok(result) => json!({ "type": "done", "result": result }),
            Err(message) => json!({ "type": "error", "message": message }),
        }));
    });
    let body = axum::body::Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|chunk| (Ok::<_, std::convert::Infallible>(chunk), rx))
    }));
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        body,
    )
        .into_response()
}

async fn web_chat_cancel(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<WebChatCancelRequest>,
) -> Response {
    match authorize(&state.db, &headers) {
        Ok(Some(_)) => {
            state.runtime.cancel_chat(&payload.request_id);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(None) => api_error(StatusCode::UNAUTHORIZED, "Sign in to chat."),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

/// Skills, for the web Skills page and the Chat skills picker. Editing is desktop-only.
async fn web_skills(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    match authorize(&state.db, &headers) {
        Ok(Some(_)) => match state.db.list_skills() {
            Ok(skills) => Json(json!({ "skills": skills })).into_response(),
            Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
        },
        Ok(None) => api_error(StatusCode::UNAUTHORIZED, "Sign in to see skills."),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

/// Settings the web UI may read. Paths stay on the host.
async fn web_settings(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    match authorize(&state.db, &headers) {
        Ok(Some(_)) => {}
        Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "Sign in to view settings."),
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
    match state.db.get_settings() {
        Ok(mut settings) => {
            settings.llama_cpp_path = None;
            settings.mlx_python_path = None;
            settings.hf_convert_script_path = None;
            Json(settings).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

mod web_assets {
    include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));
}

/// The page holds the session key, so it may only run its own scripts, talk to this server and
/// Hugging Face's model search, and never be framed. Mantine needs inline styles.
const WEB_UI_CSP: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; \
     img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' https://huggingface.co; \
     object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Serves the built React UI. Unknown paths fall back to `index.html` so client-side
/// routes work; API-looking paths that matched nothing stay 404.
async fn web_ui(uri: axum::http::Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/web/") || path.starts_with("/v1/") || path.starts_with("/api/") {
        return api_error(StatusCode::NOT_FOUND, "Not found.");
    }
    let find = |p: &str| web_assets::WEB_ASSETS.iter().find(|(name, _)| *name == p).map(|(_, bytes)| *bytes);
    let (name, bytes) = match find(path) {
        Some(bytes) if path != "/" => (path, bytes),
        _ => match find("/index.html") {
            Some(bytes) => ("/index.html", bytes),
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    "The web UI is not built into this binary. Run `npm run build`, then rebuild.",
                )
                    .into_response()
            }
        },
    };
    let mime = match name.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        _ => "application/octet-stream",
    };
    // Vite fingerprints everything under /assets/, so it can be cached forever.
    let cache = if name.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, cache),
            (header::CONTENT_SECURITY_POLICY, WEB_UI_CSP),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        bytes,
    )
        .into_response()
}

fn authorize(db: &Db, headers: &HeaderMap) -> Result<Option<AuthContext>, String> {
    let secret = if let Some(value) = headers.get("authorization") {
        let value = value.to_str().map_err(|err| err.to_string())?;
        value
            .strip_prefix("Bearer ")
            .map(str::trim)
            .filter(|secret| !secret.is_empty())
            .map(String::from)
    } else if let Some(value) = headers.get("x-api-key") {
        Some(
            value
                .to_str()
                .map_err(|err| err.to_string())?
                .trim()
                .to_string(),
        )
        .filter(|secret| !secret.is_empty())
    } else {
        None
    };
    let Some(secret) = secret else {
        return Ok(None);
    };
    db.resolve_api_key(secret.trim())
}

fn require_web_admin(db: &Db, headers: &HeaderMap) -> Result<AuthContext, Response> {
    match authorize(db, headers) {
        Ok(Some(auth)) if auth.role == "admin" => Ok(auth),
        Ok(Some(_)) => Err(api_error(StatusCode::FORBIDDEN, "Admin access required.")),
        Ok(None) => Err(api_error(
            StatusCode::UNAUTHORIZED,
            "Enter a valid admin API key.",
        )),
        Err(err) => Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, &err)),
    }
}

/// For the public API endpoints (`/v1/*`): skip key check when `require_api_key`
/// is disabled in settings; otherwise behave like a normal bearer-token check.
fn api_auth(db: &Db, headers: &HeaderMap) -> Result<AuthContext, Response> {
    let settings = db
        .get_settings()
        .map_err(|err| api_error(StatusCode::INTERNAL_SERVER_ERROR, &err))?;
    if !settings.require_api_key {
        return Ok(AuthContext {
            user_id: 0,
            role: "user".into(),
            api_key_prefix: "anonymous".into(),
        });
    }
    match authorize(db, headers) {
        Ok(Some(auth)) => Ok(auth),
        Ok(None) => Err(api_error(
            StatusCode::UNAUTHORIZED,
            "Missing or invalid API key.",
        )),
        Err(err) => Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, &err)),
    }
}

/// Plain HTTP from another computer would show passwords, API keys and chats to anyone on the
/// network: pages are sent to HTTPS, everything else is refused.
async fn require_https(
    ConnectInfo(conn): ConnectInfo<ConnInfo>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if conn.encrypted || conn.local {
        return next.run(req).await;
    }
    let path = req.uri().path();
    let is_page = req.method() == axum::http::Method::GET
        && !["/web/", "/v1/", "/api/"].iter().any(|prefix| path.starts_with(prefix));
    match req.headers().get(header::HOST).and_then(|host| host.to_str().ok()) {
        Some(host) if is_page => {
            axum::response::Redirect::temporary(&format!("https://{host}{path}")).into_response()
        }
        _ => api_error(
            StatusCode::FORBIDDEN,
            "LLMeter accepts only HTTPS from other computers. Use https:// instead of http://, and trust the LLMeter certificate on this device (see the README).",
        ),
    }
}

/// Blocks `/web/*` routes when the server is not in "running" state, mirroring
/// the gating applied to `/v1/*` endpoints. Static dashboard assets under
/// `/web/assets/` are exempt so the page can still render an error.
async fn web_running_guard(
    State(server): State<ServerManager>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path();
    let guarded = path.starts_with("/web/") && !path.starts_with("/web/assets/");
    if guarded && server.status().state != "running" {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLMeter API server is stopped. Start it from the desktop app or run `llmeter server start`.",
        );
    }
    next.run(req).await
}

fn require_api_server_running(server: &ServerManager) -> Result<(), Response> {
    if server.status().state == "running" {
        Ok(())
    } else {
        Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLMeter API server is stopped. Run `llmeter server start` or start it from the desktop app.",
        ))
    }
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn api_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "message": message,
                "type": "invalid_request_error"
            }
        })),
    )
        .into_response()
}


#[cfg(test)]
mod anthropic_tool_tests {
    use super::*;

    #[test]
    fn tool_schema_maps_to_openai_function() {
        let tools = vec![json!({
            "name": "Write",
            "description": "Writes a file",
            "input_schema": { "type": "object", "properties": { "file_path": { "type": "string" } } }
        })];
        let converted = anthropic_tools_to_openai(&tools);
        assert_eq!(converted[0]["type"], "function");
        assert_eq!(converted[0]["function"]["name"], "Write");
        assert_eq!(converted[0]["function"]["description"], "Writes a file");
        assert_eq!(
            converted[0]["function"]["parameters"]["properties"]["file_path"]["type"],
            "string"
        );
    }

    #[test]
    fn tool_choice_any_becomes_required() {
        assert_eq!(
            anthropic_tool_choice_to_openai(&json!({ "type": "any" })),
            Some(json!("required"))
        );
        assert_eq!(
            anthropic_tool_choice_to_openai(&json!({ "type": "tool", "name": "Read" })),
            Some(json!({ "type": "function", "function": { "name": "Read" } }))
        );
        assert_eq!(
            anthropic_tool_choice_to_openai(&json!({ "type": "web_search" })),
            None
        );
    }

    #[test]
    fn assistant_tool_use_becomes_tool_calls() {
        let mut out = Vec::new();
        anthropic_message_to_openai(
            "assistant",
            &json!([
                { "type": "text", "text": "Writing it now." },
                { "type": "tool_use", "id": "toolu_1", "name": "Write", "input": { "file_path": "/tmp/a.py" } }
            ]),
            true,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].role, "assistant");
        assert_eq!(out[0].content.to_log_text(), "Writing it now.");
        let calls = out[0].tool_calls.as_ref().unwrap();
        assert_eq!(calls[0]["id"], "toolu_1");
        assert_eq!(calls[0]["function"]["name"], "Write");
        // Arguments must be a JSON-encoded string, not an object.
        assert_eq!(
            calls[0]["function"]["arguments"].as_str().unwrap(),
            r#"{"file_path":"/tmp/a.py"}"#
        );
    }

    #[test]
    fn tool_result_leads_and_carries_its_id() {
        let mut out = Vec::new();
        anthropic_message_to_openai(
            "user",
            &json!([
                { "type": "tool_result", "tool_use_id": "toolu_1", "content": "wrote 12 lines" },
                { "type": "text", "text": "now run it" }
            ]),
            true,
            &mut out,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].role, "tool");
        assert_eq!(out[0].tool_call_id.as_deref(), Some("toolu_1"));
        assert_eq!(out[0].content.to_log_text(), "wrote 12 lines");
        assert_eq!(out[1].role, "user");
        assert_eq!(out[1].content.to_log_text(), "now run it");
    }

    #[test]
    fn openai_tool_calls_decode_back_to_tool_use() {
        let calls = vec![json!({
            "id": "call_abc",
            "type": "function",
            "function": { "name": "Bash", "arguments": "{\"command\":\"ls -la\"}" }
        })];
        let blocks = openai_tool_calls_to_anthropic(&calls);
        assert_eq!(blocks[0]["type"], "tool_use");
        assert_eq!(blocks[0]["id"], "call_abc");
        assert_eq!(blocks[0]["name"], "Bash");
        // The JSON-encoded arguments string must come back as a real object.
        assert_eq!(blocks[0]["input"]["command"], "ls -la");
    }

    #[test]
    fn missing_call_id_is_synthesized() {
        let calls = vec![json!({
            "function": { "name": "Read", "arguments": "{}" }
        })];
        let blocks = openai_tool_calls_to_anthropic(&calls);
        assert!(blocks[0]["id"].as_str().unwrap().starts_with("toolu_"));
    }

    #[test]
    fn plain_string_content_is_unchanged() {
        let mut out = Vec::new();
        anthropic_message_to_openai("user", &json!("hello"), true, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].content.to_log_text(), "hello");
        assert!(out[0].tool_calls.is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_off_reply_reports_max_tokens_and_drops_unfinished_calls() {
        let call = |name: &str, arguments: &str| json!({"id": name, "type": "function", "function": {"name": name, "arguments": arguments}});
        let calls = || Some(vec![call("done", r#"{"path":"a"}"#), call("cut", r#"{"path":"b","text":"hal"#), call("named", "")]);
        let names = |blocks: &[serde_json::Value]| blocks.iter().map(|b| b["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();

        let mut reply = response("", calls());
        reply.choices[0].finish_reason = Some("length".into());
        let (blocks, stop_reason) = anthropic_tool_blocks(&reply);
        assert_eq!((names(&blocks), stop_reason), (vec!["done".to_string()], "max_tokens"));

        // The engine stopped without saying why.
        reply.choices[0].finish_reason = None;
        let (blocks, stop_reason) = anthropic_tool_blocks(&reply);
        assert_eq!((names(&blocks), stop_reason), (vec!["done".to_string()], "tool_use"));

        // A finished call may have no arguments.
        let (blocks, stop_reason) = anthropic_tool_blocks(&response("", Some(vec![call("now", "")])));
        assert_eq!((blocks[0]["input"].clone(), stop_reason), (json!({}), "tool_use"));
        assert_eq!(anthropic_tool_blocks(&response("hi", None)).1, "end_turn");
    }

    #[test]
    fn tool_errors_and_images_reach_the_model() {
        let image = json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "QUJD" } });
        let content = json!([
            { "type": "tool_result", "tool_use_id": "t1", "is_error": true, "content": "no such file" },
            { "type": "tool_result", "tool_use_id": "t2", "content": [{ "type": "text", "text": "saved" }, image] },
            { "type": "text", "text": "what is on it?" }
        ]);
        let mut out = Vec::new();
        anthropic_message_to_openai("user", &content, true, &mut out);
        assert_eq!(out.iter().map(|m| m.role.as_str()).collect::<Vec<_>>(), ["tool", "tool", "user"]);
        assert_eq!(out[0].content.to_log_text(), "[The tool call failed]\nno such file");
        assert!(out[1].content.to_log_text().starts_with("saved\n[Image returned"));
        let sent = serde_json::to_value(&out[2].content).unwrap();
        assert_eq!(sent[1]["image_url"]["url"], "data:image/png;base64,QUJD");
        assert_eq!(sent[2]["text"], "what is on it?");

        // A model without vision gets a note, and only text.
        let mut out = Vec::new();
        anthropic_message_to_openai("user", &content, false, &mut out);
        assert_eq!(out[1].content.to_log_text(), format!("saved\n{IMAGE_NOT_READ}"));
        assert!(matches!(&out[2].content, ChatMessageContent::Text(text) if text == "what is on it?"));

        // An image the user attached.
        let mut out = Vec::new();
        anthropic_message_to_openai("user", &json!([image]), true, &mut out);
        assert!(matches!(&out[0].content, ChatMessageContent::Parts(parts) if parts.len() == 1));
    }

    fn response(text: &str, tool_calls: Option<Vec<serde_json::Value>>) -> ChatCompletionResponse {
        let mut message = ChatMessage::new("assistant", ChatMessageContent::text(text.to_string()));
        message.tool_calls = tool_calls;
        serde_json::from_value(json!({
            "id": "r1", "object": "chat.completion", "created": 1, "model": "m",
            "choices": [{ "index": 0, "message": message, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 2, "completion_tokens": 3, "total_tokens": 5 }
        }))
        .unwrap()
    }

    #[test]
    fn unstreamed_reply_becomes_one_chunk_plus_optional_usage() {
        let calls = vec![json!({"id":"c1","type":"function","function":{"name":"f","arguments":"{}"}})];
        let chunks = openai_chunks_from_response(&response("hi", Some(calls)), false);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0]["object"], "chat.completion.chunk");
        assert_eq!(chunks[0]["choices"][0]["delta"]["content"], "hi");
        assert_eq!(chunks[0]["choices"][0]["delta"]["tool_calls"][0]["index"], 0);

        let chunks = openai_chunks_from_response(&response("hi", None), true);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[1]["choices"], json!([]));
        assert_eq!(chunks[1]["usage"]["total_tokens"], 5);
    }

    #[test]
    fn anthropic_tail_closes_streamed_text_or_sends_it_whole() {
        let names = |events: &[AnthropicEvent]| events.iter().map(|(name, _)| *name).collect::<Vec<_>>();
        // Text already streamed: only close it.
        let tail = anthropic_tail_events(true, "abc", "hm", &[], "max_tokens", 1, 2);
        assert_eq!(names(&tail), ["content_block_stop", "message_delta", "message_stop"]);
        assert_eq!(tail[1].1["delta"]["stop_reason"], "max_tokens");
        // Nothing streamed: send the text, then a tool_use block at the next index.
        let tool = json!({"type":"tool_use","id":"t1","name":"f","input":{"a":1}});
        let tail = anthropic_tail_events(false, "abc", "hm", &[tool], "tool_use", 1, 2);
        assert_eq!(tail[1].1["delta"]["text"], "abc");
        assert_eq!(tail[3].1["index"], 1);
        assert_eq!(tail[3].1["content_block"]["type"], "tool_use");
        assert_eq!(tail[6].1["delta"]["stop_reason"], "tool_use");
    }

    #[test]
    fn a_reply_that_only_thought_returns_its_thinking() {
        let tail = anthropic_tail_events(false, "", "hm", &[], "max_tokens", 1, 2);
        assert_eq!(tail[0].1["content_block"]["type"], "thinking");
        assert_eq!(tail[1].1["delta"]["thinking"], "hm");
        assert_eq!(tail[3].1["delta"]["stop_reason"], "max_tokens");
        // Without thinking the client still gets an empty text block.
        assert_eq!(anthropic_tail_events(false, "", "", &[], "end_turn", 1, 2)[0].1["content_block"]["type"], "text");

        assert_eq!(openai_reply(&response("", None), "hm")["choices"][0]["message"]["reasoning_content"], "hm");
        assert!(openai_reply(&response("hi", None), "")["choices"][0]["message"].get("reasoning_content").is_none());
    }
}

#[cfg(test)]
mod secure_connection_tests {
    use super::*;
    use axum::extract::connect_info::MockConnectInfo;

    const SETUP: &str = r#"{"username":"admin","display_name":"Admin","password":"Str0ng!Passw0rd"}"#;

    async fn setup(client: &reqwest::Client, base: &str) -> reqwest::Response {
        client.post(format!("{base}/web/setup")).header("content-type", "application/json").body(SETUP).send().await.unwrap()
    }

    #[tokio::test]
    async fn one_port_serves_trusted_https_and_local_http() {
        let root = std::env::temp_dir().join(format!("llmeter-tls-{}-{}", std::process::id(), now_ts()));
        let db = Db::new(root.join("test.sqlite"), root.join("store"));
        db.init().unwrap();
        // A free port, released for the server to take.
        let port = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        let settings = json!({ "host": "0.0.0.0", "port": port, "allow_non_localhost": true, "require_api_key": true });
        db.save_settings(serde_json::from_value(settings).unwrap()).unwrap();
        let server = ServerManager::new();
        let status = server.start(db.clone(), ModelRuntime::new(), root.join("sessions")).await.unwrap();
        assert_eq!(status.state, "running", "{:?}", status.error);
        // A second server cannot take the port, and must say so.
        assert!(ServerManager::new().start(db.clone(), ModelRuntime::new(), root.join("sessions")).await.is_err());

        // A client that never says anything must not hold up the others.
        let _silent = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let https = format!("https://127.0.0.1:{port}");
        let plain = reqwest::Client::builder().no_proxy().build().unwrap();
        assert!(plain.get(format!("{https}/web/setup-state")).send().await.is_err(), "unknown certificate is refused");

        let ca = std::fs::read(crate::tls::ca_cert_path(&db.tls_dir())).unwrap();
        let trusting = reqwest::Client::builder()
            .no_proxy()
            .add_root_certificate(reqwest::Certificate::from_pem(&ca).unwrap())
            .build()
            .unwrap();
        assert_eq!(setup(&trusting, &https).await.status(), 200);
        assert_eq!(plain.get(format!("http://127.0.0.1:{port}/web/setup-state")).send().await.unwrap().status(), 200);

        // Other websites may preflight the public API, but not the web UI's routes.
        for (path, allowed) in [("/v1/chat/completions", true), ("/web/login", false)] {
            let reply = plain
                .request(reqwest::Method::OPTIONS, format!("http://127.0.0.1:{port}{path}"))
                .header("origin", "https://evil.example")
                .header("access-control-request-method", "POST")
                .send()
                .await
                .unwrap();
            assert_eq!(reply.headers().contains_key("access-control-allow-origin"), allowed, "{path}");
        }

        // The same authority is used again after a restart, so devices keep trusting it.
        Tls::load_or_create(&db.tls_dir()).unwrap();
        assert_eq!(std::fs::read(crate::tls::ca_cert_path(&db.tls_dir())).unwrap(), ca);
        #[cfg(unix)]
        for file in [root.join("test.sqlite"), db.tls_dir().join("llmeter-ca-key.pem")] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "{}", file.display());
        }
        server.stop();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn other_computers_need_https() {
        let app = Router::new()
            .fallback(|| async { "reached" })
            .layer(axum::middleware::from_fn(require_https));
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        for (local, encrypted, page, api) in [(true, false, 200, 200), (false, true, 200, 200), (false, false, 307, 403)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let app = app.clone().layer(MockConnectInfo(ConnInfo { local, encrypted }));
            let task = tokio::spawn(async move { axum::serve(listener, app).await });
            let reply = client.get(format!("http://{addr}/")).send().await.unwrap();
            assert_eq!(reply.status(), page);
            if page == 307 {
                assert_eq!(reply.headers()["location"], format!("https://{addr}/"));
            }
            assert_eq!(client.post(format!("http://{addr}/web/login")).send().await.unwrap().status(), api);
            assert_eq!(client.get(format!("http://{addr}/v1/models")).send().await.unwrap().status(), api);
            task.abort();
        }
    }
}
