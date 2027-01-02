use crate::child_guard::ChildGuard;
use crate::db::Db;
use crate::model_info::ModelInfo;
use crate::runtime_backend::{launch_command, RuntimeBackend};
use crate::reasoning::ReasoningSupport;
use crate::types::{LoadedModelStatus, ModelLoadSettings, ModelRecord, QueueModelSummary, QueueSnapshot, QueueTask};
use std::collections::HashMap;
use std::net::TcpListener as StdTcpListener;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio::time::{sleep, Duration};

const MAX_LOG_LINES: usize = 500;
const CACHE_TTL_TICK_SECS: u64 = 10;

/// Who a queued request belongs to, so users can see where their own requests are.
#[derive(Debug, Clone)]
pub struct TaskOwner {
    /// 0 when the API does not require a key (anonymous requests).
    pub user_id: i64,
    /// "desktop", "web", or the API key prefix the request used.
    pub source: String,
    /// The route or flow that made the request, e.g. "/v1/chat/completions".
    pub endpoint: String,
}

impl TaskOwner {
    pub fn new(user_id: i64, source: impl Into<String>, endpoint: impl Into<String>) -> Self {
        Self { user_id, source: source.into(), endpoint: endpoint.into() }
    }
}

/// The queue as `user_id` may see it. Only admins get everyone's requests, and only when
/// they ask for `scope = "all"`; then each request is labelled with its user.
pub async fn queue_status(db: &Db, runtime: &ModelRuntime, user_id: i64, role: &str, scope: Option<&str>) -> QueueSnapshot {
    let include_all = role == "admin" && scope == Some("all");
    let mut snapshot = runtime.queue_snapshot(user_id, include_all).await;
    if include_all {
        let users = db.list_users().unwrap_or_default();
        for task in &mut snapshot.tasks {
            task.username = users.iter().find(|u| u.id == task.user_id).map(|u| u.display_name.clone());
        }
    }
    snapshot
}

#[derive(Debug, Clone)]
struct TaskEntry {
    id: u64,
    owner: TaskOwner,
    model: String,
    running: bool,
    enqueued_at: i64,
    started_at: Option<i64>,
}

/// Requests waiting for or holding a model slot, in arrival order. Tokio's semaphore hands
/// out permits first come first served, so the order here is the order they will run in.
#[derive(Default)]
struct TaskRegistry {
    next_id: u64,
    entries: Vec<TaskEntry>,
}

/// Removes a task from the registry when the request finishes or is dropped while queued.
struct TaskGuard {
    tasks: Arc<std::sync::Mutex<TaskRegistry>>,
    id: u64,
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.tasks.lock().unwrap().entries.retain(|task| task.id != self.id);
    }
}

/// Holds a model's request slot and its `active` count. Dropping it (including when the
/// request future is cancelled) frees the slot and starts the idle-eject clock.
pub struct RequestSlot {
    runtime: ModelRuntime,
    runtime_name: String,
    _permit: OwnedSemaphorePermit,
    _task: TaskGuard,
}

impl Drop for RequestSlot {
    fn drop(&mut self) {
        let runtime = self.runtime.clone();
        let name = std::mem::take(&mut self.runtime_name);
        tokio::spawn(async move { runtime.decrement_active(&name).await });
    }
}

#[derive(Clone)]
pub struct ModelRuntime {
    inner: Arc<Mutex<HashMap<String, LoadedModel>>>,
    loading: Arc<Mutex<HashMap<String, ModelRecord>>>,
    active: Arc<Mutex<HashMap<String, usize>>>,
    gates: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
    /// Requests waiting for a slot, per model (running ones not included).
    waiting: Arc<std::sync::Mutex<HashMap<String, usize>>>,
    /// In-flight chat requests by request ID, so the user can stop them.
    chat_cancels: Arc<std::sync::Mutex<HashMap<String, Arc<tokio::sync::Notify>>>>,
    last_used: Arc<Mutex<HashMap<String, std::time::Instant>>>,
    /// When each model's KV cache was last erased by the cache TTL.
    cache_cleared: Arc<Mutex<HashMap<String, std::time::Instant>>>,
    logs: Arc<Mutex<Vec<String>>>,
    tasks: Arc<std::sync::Mutex<TaskRegistry>>,
    /// Turns true once, when the app quits: stops loads in progress and refuses new ones.
    shutdown: Arc<tokio::sync::watch::Sender<bool>>,
    pub client: reqwest::Client,
    pub compactor: crate::compact::Compactor,
    pub recent_requests: Arc<crate::limits::RecentRequests>,
    pub downloads: crate::model_downloads::DownloadQueue,
}

impl Default for ModelRuntime {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            loading: Arc::new(Mutex::new(HashMap::new())),
            active: Arc::new(Mutex::new(HashMap::new())),
            gates: Arc::new(Mutex::new(HashMap::new())),
            waiting: Arc::new(std::sync::Mutex::new(HashMap::new())),
            chat_cancels: Arc::new(std::sync::Mutex::new(HashMap::new())),
            last_used: Arc::new(Mutex::new(HashMap::new())),
            cache_cleared: Arc::new(Mutex::new(HashMap::new())),
            logs: Arc::new(Mutex::new(Vec::new())),
            tasks: Arc::new(std::sync::Mutex::new(TaskRegistry::default())),
            shutdown: Arc::new(tokio::sync::watch::channel(false).0),
            client: reqwest::Client::new(),
            compactor: Default::default(),
            recent_requests: Default::default(),
            downloads: Default::default(),
        }
    }
}

struct LoadedModel {
    model: ModelRecord,
    runtime_name: String,
    port: u16,
    context_length: Option<u32>,
    n_threads: Option<u32>,
    load_settings: Option<ModelLoadSettings>,
    reasoning: Option<ReasoningSupport>,
    info: ModelInfo,
    child: Child,
    /// Held only for its effect: stops `child` if LLMeter dies without shutting down.
    _guard: ChildGuard,
    backend: RuntimeBackend,
    /// Request slots (llama-server `--parallel`), the size of this model's request gate.
    slots: usize,
}

impl LoadedModel {
    fn reads_images(&self) -> bool {
        self.info.input_modalities.contains(&"image")
    }
}

/// How long a model's queue may get, from Settings (`SettingsRecord::queue_limits`).
/// `None` means no limit.
#[derive(Debug, Clone, Copy, Default)]
pub struct QueueLimits {
    /// Requests that may wait (not counting the ones running) before new ones are refused.
    pub max_waiting: Option<usize>,
    /// How long a request may wait for a slot.
    pub max_wait: Option<Duration>,
}

/// Start of the error when a model's queue is full. The API answers it with 429.
pub const QUEUE_FULL_ERROR: &str = "The model's request queue is full";
/// Start of the error when a request waited too long. The API answers it with 503.
pub const QUEUE_TIMEOUT_ERROR: &str = "Timed out waiting in the model's request queue";

/// Holds one place in a model's waiting count; gives it back when dropped.
struct WaitingPlace {
    waiting: Arc<std::sync::Mutex<HashMap<String, usize>>>,
    name: String,
}

impl Drop for WaitingPlace {
    fn drop(&mut self) {
        let mut waiting = self.waiting.lock().unwrap();
        if let Some(count) = waiting.get_mut(&self.name) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                waiting.remove(&self.name);
            }
        }
    }
}

/// Undoes `increment_active` if a queued request is dropped before it gets a slot.
struct CancelGuard {
    runtime: ModelRuntime,
    name: Option<String>,
}

impl CancelGuard {
    fn disarm(mut self) {
        self.name = None;
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Some(name) = self.name.take() {
            let runtime = self.runtime.clone();
            tokio::spawn(async move { runtime.decrement_active(&name).await });
        }
    }
}

impl ModelRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn logs(&self) -> Vec<String> {
        self.logs.lock().await.clone()
    }

    pub async fn push_log(&self, line: String) {
        // Runtime Logs are only in memory; errors must outlive the app, so they also go to the log file.
        if line.contains("ERROR") {
            tracing::error!("{line}");
        }
        let mut buf = self.logs.lock().await;
        buf.push(line);
        if buf.len() > MAX_LOG_LINES {
            let excess = buf.len() - MAX_LOG_LINES;
            buf.drain(..excess);
        }
    }

    pub async fn clear_logs(&self) {
        self.logs.lock().await.clear();
    }

    pub async fn statuses(&self) -> Vec<LoadedModelStatus> {
        let mut inner = self.inner.lock().await;
        let active = self.active.lock().await;
        let mut statuses = Vec::with_capacity(inner.len());
        let mut exited = Vec::new();

        for (runtime_name, loaded) in inner.iter_mut() {
            let busy = active.get(runtime_name).copied().unwrap_or(0) > 0;
            match loaded.child.try_wait() {
                Ok(Some(status)) => {
                    let model_name = loaded.runtime_name.clone();
                    exited.push(runtime_name.clone());
                    statuses.push(LoadedModelStatus {
                        loaded: false,
                        loading: false,
                        busy: false,
                        model_id: None,
                        model_name: None,
                        model_type: None,
                        mmproj_path: None,
                        port: None,
                        context_length: None,
                        n_threads: None,
                        load_settings: None,
                        reasoning: None,
                        reads_images: false,
                        error: Some(format!(
                            "Loaded model process for '{model_name}' exited with {status}."
                        )),
                    });
                }
                Ok(None) => statuses.push(LoadedModelStatus {
                    loaded: true,
                    loading: false,
                    busy,
                    model_id: Some(loaded.model.id),
                    model_name: Some(loaded.runtime_name.clone()),
                    model_type: loaded.model.model_type.clone(),
                    mmproj_path: loaded.model.mmproj_path.clone(),
                    port: Some(loaded.port),
                    context_length: loaded.context_length,
                    n_threads: loaded.n_threads,
                    load_settings: loaded.load_settings.clone(),
                    reasoning: loaded.reasoning.clone(),
                    reads_images: loaded.reads_images(),
                    error: None,
                }),
                Err(err) => statuses.push(LoadedModelStatus {
                    loaded: false,
                    loading: false,
                    busy,
                    model_id: Some(loaded.model.id),
                    model_name: Some(loaded.runtime_name.clone()),
                    model_type: loaded.model.model_type.clone(),
                    mmproj_path: loaded.model.mmproj_path.clone(),
                    port: Some(loaded.port),
                    context_length: loaded.context_length,
                    n_threads: loaded.n_threads,
                    load_settings: loaded.load_settings.clone(),
                    reasoning: loaded.reasoning.clone(),
                    reads_images: loaded.reads_images(),
                    error: Some(err.to_string()),
                }),
            }
        }

        for runtime_name in exited {
            inner.remove(&runtime_name);
        }
        drop(inner);
        drop(active);

        // Include models that are currently being loaded.
        let loading = self.loading.lock().await;
        for (runtime_name, model) in loading.iter() {
            statuses.push(LoadedModelStatus {
                loaded: false,
                loading: true,
                busy: false,
                model_id: Some(model.id),
                model_name: Some(runtime_name.clone()),
                model_type: model.model_type.clone(),
                mmproj_path: model.mmproj_path.clone(),
                port: None,
                context_length: None,
                n_threads: None,
                load_settings: None,
                reasoning: None,
                reads_images: reads_images(model),
                error: None,
            });
        }

        statuses
    }

    /// Waits for a free request slot on `runtime_name`. The model counts as busy from the
    /// moment the request queues, so it cannot be auto-ejected while requests are waiting.
    /// Fails with `QUEUE_FULL_ERROR` when `limits.max_waiting` requests are already waiting,
    /// and with `QUEUE_TIMEOUT_ERROR` after waiting `limits.max_wait`.
    pub async fn acquire_slot(&self, runtime_name: &str, owner: &TaskOwner, limits: QueueLimits) -> Result<RequestSlot, String> {
        // The gate is sized when the model loads (see `load_model_inner`); a model that is
        // not loaded falls back to one at a time and fails later at `endpoint_for`.
        let gate = self
            .gates
            .lock()
            .await
            .entry(runtime_name.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(1)))
            .clone();
        if let Ok(permit) = gate.clone().try_acquire_owned() {
            self.increment_active(runtime_name).await;
            let task = self.register_task(runtime_name, owner);
            self.mark_task_running(task.id);
            return Ok(RequestSlot { runtime: self.clone(), runtime_name: runtime_name.to_string(), _permit: permit, _task: task });
        }
        let place = self.take_waiting_place(runtime_name, limits.max_waiting);
        let Some(place) = place else {
            let max = limits.max_waiting.unwrap_or_default();
            self.push_log(format!("[{runtime_name}] Queue full ({max} waiting); request refused.")).await;
            return Err(format!("{QUEUE_FULL_ERROR} ({max} requests waiting). Try again later."));
        };
        self.increment_active(runtime_name).await;
        // Listed on the Queue page while it waits; dropped (and unlisted) if it gives up.
        let task = self.register_task(runtime_name, owner);
        self.push_log(format!("[{runtime_name}] Busy; request queued.")).await;
        // If this request is dropped while queued, release its busy count.
        let cancel = CancelGuard { runtime: self.clone(), name: Some(runtime_name.to_string()) };
        let acquire = gate.acquire_owned();
        let permit = match limits.max_wait {
            Some(max_wait) => match tokio::time::timeout(max_wait, acquire).await {
                Ok(permit) => permit,
                Err(_) => {
                    self.push_log(format!("[{runtime_name}] Request waited {}s in the queue; gave up.", max_wait.as_secs())).await;
                    return Err(format!(
                        "{QUEUE_TIMEOUT_ERROR} after {}s. The model is busy; try again later.",
                        max_wait.as_secs()
                    ));
                }
            },
            None => acquire.await,
        }
        .expect("request gate is never closed");
        cancel.disarm();
        drop(place);
        self.mark_task_running(task.id);
        Ok(RequestSlot { runtime: self.clone(), runtime_name: runtime_name.to_string(), _permit: permit, _task: task })
    }

    fn register_task(&self, runtime_name: &str, owner: &TaskOwner) -> TaskGuard {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.next_id += 1;
        let id = tasks.next_id;
        tasks.entries.push(TaskEntry {
            id,
            owner: owner.clone(),
            model: runtime_name.to_string(),
            running: false,
            enqueued_at: crate::auth::now_ts(),
            started_at: None,
        });
        TaskGuard { tasks: self.tasks.clone(), id }
    }

    fn mark_task_running(&self, id: u64) {
        if let Some(task) = self.tasks.lock().unwrap().entries.iter_mut().find(|t| t.id == id) {
            task.running = true;
            task.started_at = Some(crate::auth::now_ts());
        }
    }

    /// The request queue as `user_id` may see it: their own requests (everyone's when
    /// `include_all` is set, for admins), plus per-model counts so a user can tell how busy a
    /// model is without seeing whose requests are ahead of them.
    pub async fn queue_snapshot(&self, user_id: i64, include_all: bool) -> QueueSnapshot {
        let entries = self.tasks.lock().unwrap().entries.clone();
        let mut models: Vec<QueueModelSummary> = Vec::new();
        let mut tasks = Vec::new();
        for entry in &entries {
            let index = match models.iter().position(|m| m.model == entry.model) {
                Some(index) => index,
                None => {
                    models.push(QueueModelSummary { model: entry.model.clone(), running: 0, queued: 0, slots: 0 });
                    models.len() - 1
                }
            };
            let summary = &mut models[index];
            let position = if entry.running {
                summary.running += 1;
                None
            } else {
                summary.queued += 1;
                Some(summary.queued)
            };
            if include_all || entry.owner.user_id == user_id {
                tasks.push(QueueTask {
                    id: entry.id,
                    model: entry.model.clone(),
                    state: if entry.running { "running" } else { "queued" }.into(),
                    position,
                    user_id: entry.owner.user_id,
                    username: None,
                    source: entry.owner.source.clone(),
                    endpoint: entry.owner.endpoint.clone(),
                    enqueued_at: entry.enqueued_at,
                    started_at: entry.started_at,
                });
            }
        }
        let gates = self.gates.lock().await;
        for summary in &mut models {
            let free = gates.get(&summary.model).map(|gate| gate.available_permits()).unwrap_or(0);
            summary.slots = summary.running + free;
        }
        QueueSnapshot { tasks, models, now: crate::auth::now_ts() }
    }

    /// Count one more request waiting on `runtime_name`, unless `max_waiting` already are.
    fn take_waiting_place(&self, runtime_name: &str, max_waiting: Option<usize>) -> Option<WaitingPlace> {
        let mut waiting = self.waiting.lock().unwrap();
        let count = waiting.entry(runtime_name.to_string()).or_insert(0);
        if max_waiting.is_some_and(|max| *count >= max) {
            return None;
        }
        *count += 1;
        Some(WaitingPlace { waiting: self.waiting.clone(), name: runtime_name.to_string() })
    }

    /// Requests waiting for a slot on `runtime_name`, not counting running ones.
    #[cfg(test)]
    pub fn waiting_count(&self, runtime_name: &str) -> usize {
        self.waiting.lock().unwrap().get(runtime_name).copied().unwrap_or(0)
    }

    pub fn register_chat(&self, request_id: &str) -> Arc<tokio::sync::Notify> {
        let notify = Arc::new(tokio::sync::Notify::new());
        self.chat_cancels.lock().unwrap().insert(request_id.to_string(), notify.clone());
        notify
    }

    pub fn finish_chat(&self, request_id: &str) {
        self.chat_cancels.lock().unwrap().remove(request_id);
    }

    pub fn cancel_chat(&self, request_id: &str) {
        if let Some(notify) = self.chat_cancels.lock().unwrap().get(request_id) {
            notify.notify_one();
        }
    }

    pub async fn increment_active(&self, runtime_name: &str) {
        let mut active = self.active.lock().await;
        *active.entry(runtime_name.to_string()).or_insert(0) += 1;
    }

    pub async fn decrement_active(&self, runtime_name: &str) {
        let mut active = self.active.lock().await;
        if let Some(count) = active.get_mut(runtime_name) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                active.remove(runtime_name);
            }
        }
        drop(active);
        self.last_used.lock().await.insert(runtime_name.to_string(), std::time::Instant::now());
    }

    pub async fn loaded_model_ids(&self) -> Vec<i64> {
        self.inner.lock().await.values().map(|m| m.model.id).collect()
    }

    pub async fn endpoint_for(&self, model_name: &str) -> Result<String, String> {
        let inner = self.inner.lock().await;
        if inner.is_empty() {
            return Err("Load a model into RAM before requesting chat completions.".into());
        }
        let port = inner
            .get(model_name)
            .ok_or_else(|| format!("Model '{model_name}' is not loaded. Load it before requesting chat completions."))?
            .port;
        Ok(format!("http://127.0.0.1:{port}/v1/chat/completions"))
    }

    pub async fn prepare_chat_payload(&self, model_name: &str, payload: serde_json::Value) -> Result<serde_json::Value, String> {
        let inner = self.inner.lock().await;
        let loaded = inner.get(model_name).ok_or_else(|| format!("Model '{model_name}' is not loaded."))?;
        let mut payload = crate::runtime_backend::prepare_payload(loaded.backend, payload, loaded.load_settings.as_ref(), loaded.reasoning.as_ref(), loaded.reads_images())?;
        if loaded.backend == RuntimeBackend::Mlx {
            payload["model"] = crate::omlx::model_id(&loaded.model).into();
        }
        Ok(payload)
    }

    /// The context window of a loaded model and what to do as a chat fills it.
    pub async fn context_policy(&self, model_name: &str) -> Option<crate::compact::ContextPolicy> {
        let inner = self.inner.lock().await;
        let loaded = inner.get(model_name)?;
        let window = loaded.info.context_length.or(loaded.context_length)?;
        Some(crate::compact::ContextPolicy {
            window,
            percent: loaded.load_settings.as_ref().map_or(Some(crate::compact::DEFAULT_PERCENT), |s| s.compact_percent),
            max_tokens: loaded.load_settings.as_ref().filter(|s| s.limit_response_length).and_then(|s| s.max_tokens),
        })
    }

    /// Whether a loaded model reads images.
    pub async fn reads_images(&self, model_name: &str) -> bool {
        self.inner.lock().await.get(model_name).is_some_and(LoadedModel::reads_images)
    }

    /// What `/v1/models` reports about each loaded model, by runtime name.
    pub async fn model_infos(&self) -> HashMap<String, ModelInfo> {
        self.inner.lock().await.iter().map(|(name, m)| (name.clone(), m.info.clone())).collect()
    }

    /// What a llama-server process says about itself (`GET /props`): its chat template,
    /// context size and default sampling values.
    async fn llama_props(&self, port: u16) -> Option<serde_json::Value> {
        let response = self.client
            .get(format!("http://127.0.0.1:{port}/props"))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?;
        response.error_for_status().ok()?.json().await.ok()
    }

    /// Whether oMLX runs its model with the vision part. When that part does not load, oMLX
    /// falls back to text only and then drops images without an error.
    async fn omlx_runs_vision(&self, port: u16) -> bool {
        let url = format!("http://127.0.0.1:{port}/v1/models/status");
        let Ok(response) = self.client.get(url).timeout(Duration::from_secs(5)).send().await else { return false };
        let status: serde_json::Value = response.json().await.unwrap_or_default();
        status["models"].as_array().is_some_and(|models| models.iter().any(|m| m["engine_type"] == "vlm"))
    }

    pub async fn embeddings_endpoint_for(&self, model_name: &str) -> Result<String, String> {
        let inner = self.inner.lock().await;
        let loaded = inner.get(model_name).ok_or_else(|| {
            format!("Model '{model_name}' is not loaded. Load it before requesting embeddings.")
        })?;
        let enabled = loaded
            .load_settings
            .as_ref()
            .map(|s| s.enable_embeddings)
            .unwrap_or(false)
            || loaded.backend == RuntimeBackend::MlxEmbeddings;
        if !enabled {
            return Err(format!(
                "Model '{model_name}' was not loaded with embeddings enabled. Reload it with 'Enable embeddings' checked."
            ));
        }
        Ok(format!("http://127.0.0.1:{}/v1/embeddings", loaded.port))
    }

    pub async fn load_model(
        &self,
        db: &Db,
        model_id: i64,
        context_length: Option<u32>,
        n_threads: Option<u32>,
        load_settings: Option<ModelLoadSettings>,
    ) -> Result<Vec<LoadedModelStatus>, String> {
        let model = db
            .get_model_by_id(model_id)?
            .ok_or_else(|| format!("Unknown model id {model_id}."))?;
        let runtime_name = self.reserve_runtime_name(&model).await;
        let mut shutdown = self.shutdown.subscribe();
        let result = tokio::select! {
            biased;
            // Dropping the load also kills the model process it started (kill_on_drop).
            _ = shutdown.wait_for(|quitting| *quitting) => Err("LLMeter is shutting down.".to_string()),
            result = self.load_model_inner(model, runtime_name.clone(), context_length, n_threads, load_settings, db) => result,
        };
        self.loading.lock().await.remove(&runtime_name);
        result
    }

    async fn load_model_inner(
        &self,
        model: ModelRecord,
        runtime_name: String,
        context_length: Option<u32>,
        n_threads: Option<u32>,
        load_settings: Option<ModelLoadSettings>,
        db: &Db,
    ) -> Result<Vec<LoadedModelStatus>, String> {
        if model.status != "ready" {
            return Err(format!(
                "Model '{}' is not ready. Import a supported GGUF file or MLX folder.",
                model.name
            ));
        }
        // Older MLX downloads may have been recorded as GGUF by a previous build.
        // A model directory with a complete MLX snapshot is authoritative.
        let backend = if std::path::Path::new(&model.path).is_dir()
            && std::path::Path::new(&model.path).join("config.json").is_file()
        {
            if is_mlx_embedding_model(std::path::Path::new(&model.path)) {
                RuntimeBackend::MlxEmbeddings
            } else {
                RuntimeBackend::Mlx
            }
        } else {
            RuntimeBackend::for_format(&model.format)?
        };
        let effective_context_length = if backend == RuntimeBackend::Mlx {
            match (context_length, model.context_length_max) {
                (Some(chosen), Some(max)) => Some(chosen.min(max)),
                (chosen, max) => chosen.or(max),
            }
        } else if backend == RuntimeBackend::MlxEmbeddings {
            let max = crate::runtime_backend::MLX_EMBEDDINGS_MAX_TOKENS;
            Some(model.context_length_max.map_or(max, |n| n.min(max)))
        } else {
            context_length
        };
        let mut load_settings = load_settings;
        crate::compact::validate_percent(load_settings.as_ref().and_then(|s| s.compact_percent))?;
        let mut settings = db.get_settings()?;
        if backend == RuntimeBackend::MlxEmbeddings {
            if let Some(s) = load_settings.as_mut() {
                s.enable_embeddings = true;
            }
        }
        if backend != RuntimeBackend::LlamaCpp && settings.mlx_python_path.as_deref().map(str::trim).filter(|p| !p.is_empty()).is_none() {
            let python = if backend == RuntimeBackend::MlxEmbeddings {
                crate::mlx_env::ensure_embeddings(db, self).await?
            } else {
                crate::mlx_env::ensure(db, self).await?
            };
            settings.mlx_python_path = python.map(|p| p.to_string_lossy().into_owned());
        }
        if backend == RuntimeBackend::LlamaCpp {
            settings.llama_cpp_path = Some(crate::llama_server::ensure(db, self).await?.to_string_lossy().into_owned());
        }
        let draft_model_path = match load_settings.as_ref().and_then(|s| s.draft_model_id) {
            Some(_) if backend != RuntimeBackend::LlamaCpp => None,
            Some(draft_id) => {
                let draft = db
                    .get_model_by_id(draft_id)?
                    .ok_or_else(|| format!("Draft model id {draft_id} no longer exists. Pick another draft model."))?;
                if draft.id == model.id {
                    return Err("The draft model must be a different, smaller model.".into());
                }
                if draft.format != "gguf" || !std::path::Path::new(&draft.path).is_file() {
                    return Err(format!("Draft model '{}' must be an existing GGUF file.", draft.name));
                }
                Some(draft.path)
            }
            None => None,
        };
        let port = find_free_port()?;
        let slots = if backend == RuntimeBackend::MlxEmbeddings { 1 } else { ModelLoadSettings::slots(load_settings.as_ref(), &settings) };
        let omlx_base = crate::omlx::base_dir(&db.omlx_dir(), &runtime_name);
        let (executable, args) = launch_command(backend, &model, &settings, port, effective_context_length, n_threads, &load_settings, draft_model_path.as_deref(), &omlx_base)?;
        if backend == RuntimeBackend::Mlx {
            crate::omlx::write_config(&omlx_base, &model, effective_context_length, load_settings.as_ref(), slots)?;
        }
        let engine = backend.label();

        // Record the exact command line for this model load.
        {
            let cmd_line = format!(
                "[{}] $ {} {}",
                runtime_name,
                executable.display(),
                args.iter()
                    .map(|a| if a.contains('\n') {
                        "<serve_embeddings.py>".to_string()
                    } else if a.contains(' ') {
                        format!("\"{a}\"")
                    } else {
                        a.clone()
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            tracing::info!("[{}] spawning {} on port {}", runtime_name, engine, port);
            self.logs.lock().await.push(cmd_line);
        }

        let mut cmd = Command::new(&executable);
        cmd.kill_on_drop(true).env("HF_HUB_OFFLINE", "1").env("PYTHONUNBUFFERED", "1").args(&args).stdout(Stdio::null()).stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("Failed to start {engine} process: {err}. For MLX, configure a Python environment with oMLX installed."))?;
        let guard = ChildGuard::new(child.id());

        // Drain stderr into the shared log buffer on a background task.
        // For MLX it also watches for the model failing to load: oMLX logs the reason and
        // then answers /health as if nothing happened.
        let load_error: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
        if let Some(stderr) = child.stderr.take() {
            let logs = self.logs.clone();
            let model_name = runtime_name.clone();
            let load_error = load_error.clone();
            let watch_mlx = backend != RuntimeBackend::LlamaCpp;
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                let mut watch = MlxLoadWatch::default();
                while let Ok(Some(line)) = lines.next_line().await {
                    if watch_mlx {
                        if let Some(err) = watch.feed(&line) {
                            *load_error.lock().unwrap() = Some(err);
                        }
                    }
                    tracing::info!("[{}] {}", model_name, line);
                    let mut buf = logs.lock().await;
                    buf.push(format!("[{model_name}] {line}"));
                    if buf.len() > MAX_LOG_LINES {
                        let excess = buf.len() - MAX_LOG_LINES;
                        buf.drain(..excess);
                    }
                }
            });
        }

        // Poll llama-server's /health endpoint until it reports ready.
        // This is necessary because large models can take tens of seconds to
        // map into RAM; a fixed sleep would either time out too early or
        // leave the caller with a process that can't serve requests yet.
        let health_url = format!("http://127.0.0.1:{port}/health");
        let start = tokio::time::Instant::now();
        let timeout = Duration::from_secs(300);
        loop {
            if start.elapsed() >= timeout {
                let _ = child.kill().await;
                self.push_log(format!("[{runtime_name}] ERROR — timed out waiting for {engine} to start (5 min)")).await;
                return Err(format!("{engine} did not become ready within 5 minutes. Check runtime logs."));
            }
            match child.try_wait() {
                Ok(Some(exit)) => {
                    // Let the last stderr lines arrive: they may say why it exited.
                    sleep(Duration::from_millis(300)).await;
                    let reason = load_error.lock().unwrap().clone();
                    if let Some(err) = reason {
                        self.push_log(format!("[{runtime_name}] ERROR — {engine} could not load the model: {err}")).await;
                        return Err(mlx_load_error_message(engine, &err));
                    }
                    self.push_log(format!("[{runtime_name}] ERROR — {engine} exited prematurely: {exit}")).await;
                    return Err(format!(
                        "{engine} exited with {exit}. \
                         Check the executable path and model file in Settings."
                    ))
                }
                Ok(None) => {}
                Err(err) => return Err(err.to_string()),
            }
            if load_error.lock().unwrap().is_some() {
                sleep(Duration::from_millis(300)).await;
                let err = load_error.lock().unwrap().clone().unwrap_or_default();
                let _ = child.kill().await;
                self.push_log(format!("[{runtime_name}] ERROR — {engine} could not load the model: {err}")).await;
                return Err(mlx_load_error_message(engine, &err));
            }
            if let Ok(resp) = self.client
                .get(&health_url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                if resp.status().is_success() {
                    break;
                }
            }
            sleep(Duration::from_millis(500)).await;
        }

        // A one-token request proves that the model can answer.
        if backend == RuntimeBackend::Mlx {
            let warmup_url = format!("http://127.0.0.1:{port}/v1/completions");
            let warmup = self.client
                .post(&warmup_url)
                .json(&serde_json::json!({ "model": crate::omlx::model_id(&model), "prompt": "hi", "max_tokens": 1 }))
                .timeout(timeout.saturating_sub(start.elapsed()))
                .send();
            tokio::pin!(warmup);
            loop {
                let failure = load_error.lock().unwrap().clone();
                if failure.is_some() {
                    // Chained Python exceptions print the root cause first; give the
                    // final exception line a moment to arrive before reporting.
                    sleep(Duration::from_millis(300)).await;
                    let err = load_error.lock().unwrap().clone().unwrap_or_default();
                    let _ = child.kill().await;
                    self.push_log(format!("[{runtime_name}] ERROR — {engine} could not load the model: {err}")).await;
                    return Err(mlx_load_error_message(engine, &err));
                }
                if let Ok(Some(exit)) = child.try_wait() {
                    self.push_log(format!("[{runtime_name}] ERROR — {engine} exited prematurely: {exit}")).await;
                    return Err(format!("{engine} exited with {exit} while loading the model. Check runtime logs."));
                }
                match tokio::time::timeout(Duration::from_millis(500), &mut warmup).await {
                    Ok(Ok(resp)) if resp.status().is_success() => break,
                    Ok(Ok(resp)) => {
                        let status = resp.status();
                        let body = resp.text().await.unwrap_or_default();
                        let _ = child.kill().await;
                        self.push_log(format!("[{runtime_name}] ERROR — warmup request failed: {status} {body}")).await;
                        return Err(format!("{engine} could not run the model ({status}). Check runtime logs."));
                    }
                    Ok(Err(err)) => {
                        let _ = child.kill().await;
                        self.push_log(format!("[{runtime_name}] ERROR — warmup request failed: {err}")).await;
                        return Err(format!("{engine} did not finish loading the model: {err}. Check runtime logs."));
                    }
                    Err(_) => {}
                }
            }
        }

        // The model's chat template says which reasoning options it has.
        let props = match backend {
            RuntimeBackend::LlamaCpp => self.llama_props(port).await,
            _ => None,
        };
        let template = match backend {
            RuntimeBackend::LlamaCpp => props.as_ref().and_then(|p| p["chat_template"].as_str()).map(str::to_string),
            RuntimeBackend::Mlx => crate::reasoning::mlx_chat_template(std::path::Path::new(&model.path)),
            RuntimeBackend::MlxEmbeddings => None,
        };
        let reasoning = template.as_deref().and_then(crate::reasoning::detect);
        let mut info = crate::model_info::describe(
            backend,
            &model,
            effective_context_length,
            load_settings.as_ref(),
            props.as_ref(),
            template.is_some(),
            reasoning.as_ref(),
        );
        if backend == RuntimeBackend::Mlx && info.input_modalities.contains(&"image") && !self.omlx_runs_vision(port).await {
            info.input_modalities.retain(|kind| *kind != "image");
            self.push_log(format!("[{runtime_name}] oMLX could not load the vision part of this model; it reads text only")).await;
        }

        tracing::info!("[{}] model ready on port {}", runtime_name, port);
        self.push_log(format!("[{runtime_name}] Ready — model loaded on :{port}")).await;
        self.gates.lock().await.insert(runtime_name.clone(), Arc::new(Semaphore::new(slots)));
        self.last_used.lock().await.insert(runtime_name.clone(), std::time::Instant::now());
        self.compactor.forget(&runtime_name);
        let mut inner = self.inner.lock().await;
        inner.insert(
            runtime_name.clone(),
            LoadedModel {
                model,
                runtime_name,
                port,
                context_length: effective_context_length,
                n_threads,
                load_settings,
                reasoning,
                info,
                child,
                _guard: guard,
                backend,
                slots,
            },
        );
        drop(inner);
        Ok(self.statuses().await)
    }

    pub async fn eject_model(
        &self,
        model_name: Option<String>,
    ) -> Result<Vec<LoadedModelStatus>, String> {
        let mut loaded = {
            let mut inner = self.inner.lock().await;
            let active = self.active.lock().await;
            if let Some(ref name) = model_name {
                if active.get(name).copied().unwrap_or(0) > 0 {
                    return Err(format!("Model '{name}' is currently processing a request. Wait for it to finish before ejecting."));
                }
                inner.remove(name).into_iter().collect::<Vec<_>>()
            } else {
                let busy: Vec<_> = inner.keys().filter(|k| active.get(*k).copied().unwrap_or(0) > 0).cloned().collect();
                if !busy.is_empty() {
                    return Err(format!("Model(s) {} are currently processing requests. Wait for them to finish.", busy.join(", ")));
                }
                inner.drain().map(|(_, loaded)| loaded).collect::<Vec<_>>()
            }
        };
        {
            let mut last_used = self.last_used.lock().await;
            for model in &loaded {
                last_used.remove(&model.runtime_name);
            }
        }
        for model in &mut loaded {
            let _ = model.child.kill().await;
            let _ = model.child.wait().await;
            self.push_log(format!("[{}] Model ejected", model.runtime_name)).await;
        }
        Ok(self.statuses().await)
    }

    /// Kills every loaded model process, even ones mid-request. For shutdown only: unlike
    /// `eject_model`, it never refuses because a model is busy, so nothing is left running.
    /// Models still loading are stopped too. Safe to call more than once.
    pub async fn shutdown_all(&self) {
        self.shutdown.send_replace(true);
        let start = std::time::Instant::now();
        while !self.loading.lock().await.is_empty() && start.elapsed() < Duration::from_secs(3) {
            sleep(Duration::from_millis(20)).await;
        }
        let mut loaded: Vec<LoadedModel> =
            self.inner.lock().await.drain().map(|(_, loaded)| loaded).collect();
        self.last_used.lock().await.clear();
        for model in &mut loaded {
            let _ = model.child.kill().await;
            let _ = model.child.wait().await;
            self.push_log(format!("[{}] Model stopped (shutdown)", model.runtime_name)).await;
        }
    }

    pub async fn eject_model_id(&self, model_id: i64) -> Result<Vec<LoadedModelStatus>, String> {
        let mut loaded = {
            let mut inner = self.inner.lock().await;
            let active = self.active.lock().await;
            let matching_names: Vec<_> = inner
                .iter()
                .filter_map(|(runtime_name, loaded)| {
                    (loaded.model.id == model_id).then(|| runtime_name.clone())
                })
                .collect();
            for name in &matching_names {
                if active.get(name).copied().unwrap_or(0) > 0 {
                    return Err(format!("Model '{name}' is currently processing a request. Wait for it to finish before ejecting."));
                }
            }
            matching_names
                .into_iter()
                .filter_map(|runtime_name| inner.remove(&runtime_name))
                .collect::<Vec<_>>()
        };
        {
            let mut last_used = self.last_used.lock().await;
            for model in &loaded {
                last_used.remove(&model.runtime_name);
            }
        }
        for model in &mut loaded {
            let _ = model.child.kill().await;
            let _ = model.child.wait().await;
            self.push_log(format!("[{}] Model ejected", model.runtime_name)).await;
        }
        Ok(self.statuses().await)
    }

    /// Erases every slot's KV cache of a llama.cpp model that has been idle for longer than
    /// its `cache_ttl_secs`. Runs once per idle period: a new request re-arms it.
    pub fn start_cache_ttl_loop(&self) {
        let runtime = self.clone();
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_secs(CACHE_TTL_TICK_SECS)).await;
                runtime.expire_idle_caches().await;
            }
        });
    }

    pub async fn expire_idle_caches(&self) -> Vec<String> {
        let due: Vec<(String, u16, usize)> = {
            let inner = self.inner.lock().await;
            let last_used = self.last_used.lock().await;
            let cleared = self.cache_cleared.lock().await;
            let now = std::time::Instant::now();
            inner
                .iter()
                .filter(|(_, loaded)| loaded.backend == RuntimeBackend::LlamaCpp)
                .filter_map(|(name, loaded)| {
                    let settings = loaded.load_settings.as_ref()?;
                    let ttl = settings.cache_ttl_secs.filter(|t| *t > 0)?;
                    // A sleeping llama-server has no cache left, and erasing would wake it up.
                    if settings.sleep_idle_secs.is_some_and(|s| s > 0 && s <= ttl + CACHE_TTL_TICK_SECS as u32) {
                        return None;
                    }
                    let used = *last_used.get(name)?;
                    let idle = now.duration_since(used).as_secs() >= ttl as u64;
                    let already = cleared.get(name).is_some_and(|at| *at >= used);
                    (idle && !already).then(|| (name.clone(), loaded.port, loaded.slots))
                })
                .collect()
        };
        let mut expired = Vec::new();
        for (name, port, slots) in due {
            let gate = self.gates.lock().await.get(&name).cloned();
            let Some(gate) = gate else { continue };
            // Hold every request slot so no request can start while its cache is erased.
            // A busy model is skipped and retried on the next tick.
            let Ok(_all) = gate.clone().try_acquire_many_owned(slots as u32) else { continue };
            let mut erased = 0i64;
            for slot in 0..slots {
                let url = format!("http://127.0.0.1:{port}/slots/{slot}?action=erase");
                match self.client.post(&url).timeout(Duration::from_secs(10)).send().await {
                    Ok(resp) if resp.status().is_success() => {
                        let body: serde_json::Value = resp.json().await.unwrap_or_default();
                        erased += body["n_erased"].as_i64().unwrap_or(0);
                    }
                    Ok(resp) => {
                        self.push_log(format!("[{name}] Cache TTL: erasing slot {slot} failed ({})", resp.status())).await;
                    }
                    Err(err) => {
                        self.push_log(format!("[{name}] Cache TTL: erasing slot {slot} failed: {err}")).await;
                    }
                }
            }
            self.cache_cleared.lock().await.insert(name.clone(), std::time::Instant::now());
            if erased > 0 {
                self.push_log(format!("[{name}] Cache TTL reached; cleared {erased} cached tokens from {slots} slot(s)")).await;
            }
            expired.push(name);
        }
        expired
    }

    pub fn start_auto_eject_loop(&self) {
        self.start_cache_ttl_loop();
        let runtime = self.clone();
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_secs(60)).await;
                let to_eject: Vec<String> = {
                    let inner = runtime.inner.lock().await;
                    let last_used = runtime.last_used.lock().await;
                    let now = std::time::Instant::now();
                    inner
                        .iter()
                        .filter_map(|(name, loaded)| {
                            let lifetime = loaded.load_settings.as_ref()?.lifetime_secs?;
                            let lu = last_used.get(name)?;
                            if now.duration_since(*lu).as_secs() >= lifetime as u64 {
                                Some(name.clone())
                            } else {
                                None
                            }
                        })
                        .collect()
                };
                for name in to_eject {
                    let _ = runtime.eject_model(Some(name)).await;
                }
            }
        });
    }

    async fn reserve_runtime_name(&self, model: &ModelRecord) -> String {
        let inner = self.inner.lock().await;
        let mut loading = self.loading.lock().await;
        let mut name = model.name.clone();
        for index in 2.. {
            if !inner.contains_key(&name) && !loading.contains_key(&name) {
                loading.insert(name.clone(), model.clone());
                return name;
            }
            name = format!("{}:{index}", model.name);
        }
        unreachable!("unbounded runtime name search should always return");
    }

}

fn find_free_port() -> Result<u16, String> {
    let listener = StdTcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    let port = listener.local_addr().map_err(|err| err.to_string())?.port();
    Ok(port)
}

/// Spots the reason an MLX engine could not load its model on stderr: oMLX logs
/// `Failed to preload pinned model <id>: <reason>`, `serve_embeddings.py` its own line, and a
/// crash prints a Python traceback whose last `SomeError: message` line is the reason.
#[derive(Default)]
struct MlxLoadWatch {
    in_traceback: bool,
}

impl MlxLoadWatch {
    fn feed(&mut self, line: &str) -> Option<String> {
        if line.starts_with("Exception in thread") && line.contains("_generate") {
            self.in_traceback = true;
            return None;
        }
        if let Some((_, rest)) = line.split_once("Failed to preload pinned model ") {
            let reason = rest.split_once(": ").map_or(rest, |(_, reason)| reason);
            return Some(reason.trim().to_string());
        }
        // Printed by python/serve_embeddings.py before it exits.
        if let Some(reason) = line.strip_prefix("embedding model load failed:") {
            return Some(reason.trim().to_string());
        }
        if let Some((_, reason)) = line.split_once("generation thread died:") {
            self.in_traceback = true;
            let reason = reason.trim();
            return (!reason.is_empty()).then(|| reason.to_string());
        }
        if !self.in_traceback || line.starts_with(char::is_whitespace) {
            return None;
        }
        let (name, rest) = line.split_once(':')?;
        let is_exception = !name.is_empty()
            && !name.contains(' ')
            && (name.ends_with("Error") || name.ends_with("Exception"));
        is_exception.then(|| format!("{name}:{rest}").trim().to_string())
    }
}

/// True when an MLX folder holds an embedding model (a sentence-transformers
/// export or an `*Embedding*` architecture). oMLX runs chat models, so
/// these run on mlx-vlm instead.
fn is_mlx_embedding_model(dir: &std::path::Path) -> bool {
    if dir.join("modules.json").is_file() || dir.join("config_sentence_transformers.json").is_file() {
        return true;
    }
    let Ok(text) = std::fs::read_to_string(dir.join("config.json")) else { return false };
    let Ok(config) = serde_json::from_str::<serde_json::Value>(&text) else { return false };
    let model_type = config["model_type"].as_str().unwrap_or_default().to_ascii_lowercase();
    let embedding_arch = config["architectures"]
        .as_array()
        .is_some_and(|a| a.iter().filter_map(|v| v.as_str()).any(|n| n.contains("Embedding")));
    model_type.contains("embedding") || embedding_arch
}

/// What a model is for, shown as its type on the Models page. The model's own files come
/// first, then what was saved when it was added (projector, Hugging Face task, pooling).
/// Anything without a sign of being something else is an `llm`.
pub fn model_domain(model: &ModelRecord) -> &'static str {
    let dir = std::path::Path::new(&model.path);
    if dir.is_dir() {
        if is_mlx_embedding_model(dir) {
            return "embedding";
        }
        let has_vision = std::fs::read_to_string(dir.join("config.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|config| config["vision_config"].is_object());
        if has_vision {
            return "vlm";
        }
    }
    match model.model_type.as_deref() {
        Some("feature-extraction" | "sentence-similarity") => return "embedding",
        Some("text-ranking") => return "reranker",
        Some("automatic-speech-recognition" | "audio-to-audio" | "text-to-speech") => return "audio",
        Some("image-text-to-text" | "visual-question-answering" | "image-to-text") => return "vlm",
        _ => {}
    }
    if model.mmproj_path.is_some() {
        return "vlm";
    }
    match model.pooling_type.as_deref() {
        Some("rank") => "reranker",
        Some("mean" | "cls" | "last") => "embedding",
        _ => "llm",
    }
}

/// Whether a model reads images when LLMeter runs it: a GGUF with its projector, or an MLX
/// vision model whose weights still have the vision part (some conversions drop it).
pub fn reads_images(model: &ModelRecord) -> bool {
    let dir = std::path::Path::new(&model.path);
    if !dir.is_dir() {
        return model.mmproj_path.is_some();
    }
    model_domain(model) == "vlm" && mlx_tensor_names(dir).iter().any(|name| ["vision", "visual", "vit."].iter().any(|part| name.contains(part)))
}

/// Tensor names of an MLX folder, from its index or else the headers of its weight files.
fn mlx_tensor_names(dir: &std::path::Path) -> Vec<String> {
    use std::io::Read;
    let keys = |value: &serde_json::Value| value.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
    if let Ok(bytes) = std::fs::read(dir.join("model.safetensors.index.json")) {
        return serde_json::from_slice::<serde_json::Value>(&bytes).map(|index| keys(&index["weight_map"])).unwrap_or_default();
    }
    let header = |path: std::path::PathBuf| -> Option<serde_json::Value> {
        let mut file = std::fs::File::open(path).ok()?;
        let mut size = [0u8; 8];
        file.read_exact(&mut size).ok()?;
        // The format's own limit for a header is 100 MB.
        let size = Some(u64::from_le_bytes(size)).filter(|size| *size <= 100_000_000)?;
        serde_json::from_reader(file.take(size)).ok()
    };
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "safetensors"))
        .filter_map(header)
        .flat_map(|header| keys(&header))
        .collect()
}

fn mlx_load_error_message(engine: &str, err: &str) -> String {
    if err.contains("No module named 'omlx") {
        "The Python in Settings → MLX Python path has no oMLX, which chat models need. Install oMLX there, or leave the path blank to use the app's own environment.".into()
    } else if err.contains("No module named 'mlx_vlm") {
        "The Python in Settings → MLX Python path has no mlx-vlm, which embedding models need. Run `pip install mlx-vlm` there, or leave the path blank to use the app's own environment.".into()
    } else if err.contains("not supported") && err.contains("Model type") {
        format!("{engine} does not support this model's architecture ({err}). Try a GGUF build of the model with llama.cpp, or a model {engine} supports.")
    } else {
        format!("{engine} could not load the model: {err}")
    }
}

#[cfg(test)]
mod queue_limit_tests {
    use super::*;

    #[tokio::test]
    async fn full_queue_is_refused_and_long_waits_time_out() {
        let runtime = ModelRuntime::new();
        let limits = QueueLimits { max_waiting: Some(1), max_wait: Some(Duration::from_millis(200)) };
        let owner = TaskOwner::new(1, "test", "test");
        let held = runtime.acquire_slot("m", &owner, limits).await.unwrap();
        let rt = runtime.clone();
        let o = owner.clone();
        let queued = tokio::spawn(async move { rt.acquire_slot("m", &o, limits).await.map(|_| ()) });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(runtime.waiting_count("m"), 1);

        let refused = runtime.acquire_slot("m", &owner, limits).await.err().unwrap();
        assert!(refused.starts_with(QUEUE_FULL_ERROR), "{refused}");

        let timed_out = queued.await.unwrap().err().unwrap();
        assert!(timed_out.starts_with(QUEUE_TIMEOUT_ERROR), "{timed_out}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(runtime.waiting_count("m"), 0);
        assert_eq!(runtime.active.lock().await.get("m").copied(), Some(1));

        // Once the slot frees up, the next request runs straight away.
        drop(held);
        let next = runtime.acquire_slot("m", &owner, limits).await;
        assert!(next.is_ok());
    }
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
mod tests {
    use super::*;
    use crate::inference::{run_chat, ChatCompletionRequest};
    use crate::types::SaveSettingsRequest;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn requests_for_one_model_run_one_at_a_time_in_order() {
        let runtime = ModelRuntime::new();
        let owner = TaskOwner::new(1, "test", "test");
        let first = runtime.acquire_slot("m", &owner, QueueLimits::default()).await.unwrap();
        let rt = runtime.clone();
        let o = owner.clone();
        let second = tokio::spawn(async move { rt.acquire_slot("m", &o, QueueLimits::default()).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!second.is_finished(), "second request must wait for the first");
        assert_eq!(runtime.active.lock().await.get("m").copied(), Some(2));

        drop(first);
        let second = tokio::time::timeout(Duration::from_secs(2), second).await.unwrap().unwrap();
        drop(second);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(runtime.active.lock().await.get("m").is_none());

        // A queued request that is cancelled gives back its busy count.
        let held = runtime.acquire_slot("m", &owner, QueueLimits::default()).await.unwrap();
        let rt = runtime.clone();
        let o = owner.clone();
        let queued = tokio::spawn(async move { rt.acquire_slot("m", &o, QueueLimits::default()).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(50)).await;
        queued.abort();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(runtime.active.lock().await.get("m").copied(), Some(1));
        drop(held);
    }

    #[test]
    fn mlx_load_watch_reads_newer_generation_thread_died_lines() {
        let log = [
            "2026-12-19 21:42:24,792 - ERROR - mlx_lm.server generation thread died: Model type embedding_gemma2 not supported.",
            "Traceback (most recent call last):",
            "ModuleNotFoundError: No module named 'mlx_lm.models.embedding_gemma2'",
            "The above exception was the direct cause of the following exception:",
            "ValueError: Model type embedding_gemma2 not supported.",
        ];
        let mut watch = MlxLoadWatch::default();
        let found: Vec<String> = log.iter().filter_map(|l| watch.feed(l)).collect();
        assert_eq!(found.first().unwrap(), "Model type embedding_gemma2 not supported.");
        assert_eq!(found.last().unwrap(), "ValueError: Model type embedding_gemma2 not supported.");
    }

    #[test]
    fn embedding_models_are_recognised_in_mlx_folders() {
        let root = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-embed-test"));
        let st = root.join("st");
        let arch = root.join("arch");
        let llm = root.join("llm");
        for d in [&st, &arch, &llm] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(st.join("config.json"), r#"{"model_type":"gemma3_text"}"#).unwrap();
        std::fs::write(st.join("modules.json"), "[]").unwrap();
        std::fs::write(arch.join("config.json"), r#"{"model_type":"embedding_gemma2","architectures":["EmbeddingGemma2Model"]}"#).unwrap();
        std::fs::write(llm.join("config.json"), r#"{"model_type":"qwen3","architectures":["Qwen3ForCausalLM"]}"#).unwrap();
        assert!(is_mlx_embedding_model(&st));
        assert!(is_mlx_embedding_model(&arch));
        assert!(!is_mlx_embedding_model(&llm));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn model_domain_comes_from_the_files_then_the_saved_metadata() {
        let root = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-domain-test"));
        let folder = |name: &str, config: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.json"), config).unwrap();
            dir.to_string_lossy().to_string()
        };
        let model = |path: String, model_type: Option<&str>, mmproj: Option<&str>| ModelRecord {
            id: 1,
            name: "m".into(),
            path,
            size_bytes: 0,
            format: "gguf".into(),
            status: "ready".into(),
            context_length_max: None,
            created_at: 0,
            hf_repo: None,
            model_type: model_type.map(Into::into),
            mmproj_path: mmproj.map(Into::into),
            pooling_type: None,
            domain: None,
            reads_images: false,
            reasoning: None,
        };
        // An embedding model that also has a vision tower is still an embedding model.
        let embed = folder("embed", r#"{"model_type":"embedding_gemma2","vision_config":{}}"#);
        let vision = folder("vision", r#"{"model_type":"gemma4","vision_config":{}}"#);
        let text = folder("text", r#"{"model_type":"qwen3"}"#);
        assert_eq!(model_domain(&model(embed, None, None)), "embedding");
        assert_eq!(model_domain(&model(vision.clone(), None, None)), "vlm");
        assert_eq!(model_domain(&model(text.clone(), None, None)), "llm");
        // Reading images also takes the vision weights, found in the file header or the index.
        let weights = |dir: &str, tensor: &str| {
            let header = format!(r#"{{"{tensor}":{{"dtype":"F32","shape":[0],"data_offsets":[0,0]}}}}"#);
            std::fs::write(format!("{dir}/model.safetensors"), [&(header.len() as u64).to_le_bytes()[..], header.as_bytes()].concat()).unwrap();
        };
        weights(&vision, "language_model.layers.0.weight");
        assert!(!reads_images(&model(vision.clone(), None, None)));
        weights(&vision, "vision_tower.patch_embed.weight");
        assert!(reads_images(&model(vision.clone(), None, None)));
        std::fs::write(format!("{vision}/model.safetensors.index.json"), r#"{"weight_map":{"language_model.weight":"model.safetensors"}}"#).unwrap();
        assert!(!reads_images(&model(vision, None, None)));
        weights(&text, "vision_tower.weight");
        assert!(!reads_images(&model(text, None, None)));
        assert!(reads_images(&model("/missing/model.gguf".into(), None, Some("/p.gguf"))));
        let gguf = || "/missing/model.gguf".to_string();
        assert_eq!(model_domain(&model(gguf(), None, None)), "llm");
        assert_eq!(model_domain(&model(gguf(), None, Some("/p.gguf"))), "vlm");
        assert_eq!(model_domain(&model(gguf(), Some("sentence-similarity"), None)), "embedding");
        assert_eq!(model_domain(&model(gguf(), Some("text-ranking"), None)), "reranker");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mlx_load_watch_reports_the_last_exception_of_the_load_traceback() {
        let log = [
            "Exception in thread Thread-1 (_generate):",
            "Traceback (most recent call last):",
            "  File \"/x/mlx_lm/utils.py\", line 188, in _get_classes",
            "    arch = importlib.import_module(f\"mlx_lm.models.{model_type}\")",
            "ModuleNotFoundError: No module named 'mlx_lm.models.qwen4_moe'",
            "",
            "During handling of the above exception, another exception occurred:",
            "Traceback (most recent call last):",
            "ValueError: Model type qwen4_moe not supported.",
        ];
        let mut watch = MlxLoadWatch::default();
        let found: Vec<String> = log.iter().filter_map(|l| watch.feed(l)).collect();
        assert_eq!(found.last().unwrap(), "ValueError: Model type qwen4_moe not supported.");
        assert!(mlx_load_error_message("oMLX", found.last().unwrap()).contains("does not support this model's architecture"));

        // Warnings and log lines outside a load traceback are ignored.
        let mut quiet = MlxLoadWatch::default();
        assert!(quiet.feed("UserWarning: mlx_lm.server is not recommended for production").is_none());
        assert!(quiet.feed("2026-12-17 15:50:00,317 - INFO - Starting httpd").is_none());
    }

    // oMLX answers /health with 200 even when its model failed to load; the
    // load must fail with the traceback's error instead of reporting ready.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    async fn mlx_load_fails_when_omlx_cannot_load_the_model() {
        let root = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-mlx-fail-test"));
        let snapshot = root.join("mlx-model");
        std::fs::create_dir_all(&snapshot).unwrap();
        for (name, content) in [
            ("config.json", r#"{"model_type":"qwen4_moe"}"#),
            ("tokenizer_config.json", "{}"),
            ("tokenizer.json", "{}"),
            ("model.safetensors", "test weights"),
        ] {
            std::fs::write(snapshot.join(name), content).unwrap();
        }
        let executable = root.join("fake-mlx");
        std::fs::write(&executable, r#"#!/usr/bin/env python3
import sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
print("2026-12-25 18:00:00,000 - omlx.engine_pool - ERROR - Failed to preload pinned model mlx-model: Model type qwen4_moe not supported.", file=sys.stderr, flush=True)
class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if self.path == '/health' else 404)
        self.end_headers()
    def do_POST(self):
        time.sleep(60)
ThreadingHTTPServer(('127.0.0.1', int(sys.argv[sys.argv.index('--port')+1])), Handler).serve_forever()
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let db = Db::new(root.join("test.sqlite"), root.join("store"));
        db.init().unwrap();
        let settings = db.get_settings().unwrap();
        db.save_settings(SaveSettingsRequest {
            host: settings.host, port: settings.port, default_model: None,
            llama_cpp_path: None,
            mlx_python_path: Some(executable.to_string_lossy().into()),
            hf_convert_script_path: settings.hf_convert_script_path,
            allow_non_localhost: false, require_api_key: true,
            inference_defaults: None, max_concurrency: None,
            max_queue_length: None, queue_timeout_secs: None,
        }).unwrap();
        let mlx = db.import_model(snapshot.to_string_lossy().into()).unwrap();
        let runtime = ModelRuntime::new();
        let err = tokio::time::timeout(Duration::from_secs(20), runtime.load_model(&db, mlx.id, None, None, None))
            .await
            .expect("load must not hang")
            .unwrap_err();
        assert!(err.contains("qwen4_moe not supported"), "{err}");
        assert!(err.contains("does not support this model's architecture"), "{err}");
        assert!(runtime.statuses().await.iter().all(|s| !s.loaded));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Real model, real mlx-vlm. Run with a folder that has (or will get) the managed venv:
    /// LLMETER_TEST_EMBED_MODEL=<mlx folder> LLMETER_TEST_ENV_ROOT=<dir> cargo test real_mlx_embedding -- --ignored
    #[tokio::test]
    #[ignore = "needs an MLX embedding model and mlx-vlm"]
    async fn real_mlx_embedding_model_loads_and_embeds() {
        let root = std::path::PathBuf::from(std::env::var("LLMETER_TEST_ENV_ROOT").unwrap());
        let db_file = root.join(format!("{}.sqlite", crate::auth::generate_secret("embed-test")));
        let db = Db::new(db_file.clone(), root.join("store"));
        db.init().unwrap();
        let model = db.import_model(std::env::var("LLMETER_TEST_EMBED_MODEL").unwrap()).unwrap();
        let runtime = ModelRuntime::new();
        runtime.load_model(&db, model.id, None, None, None).await.unwrap();
        assert!(runtime.prepare_chat_payload(&model.name, serde_json::json!({"messages":[]})).await.is_err());
        let url = runtime.embeddings_endpoint_for(&model.name).await.unwrap();
        let body: serde_json::Value = reqwest::Client::new().post(url)
            .json(&serde_json::json!({"model": model.name, "input": [
                "task: search result | query: Which planet is known as the Red Planet?",
                "title: none | text: Mars is known as the Red Planet.",
                "title: none | text: Venus is often called Earth's twin."]}))
            .send().await.unwrap().json().await.unwrap();
        runtime.eject_model(None).await.unwrap();
        let _ = std::fs::remove_file(db_file);
        let vector = |i: usize| -> Vec<f64> {
            body["data"][i]["embedding"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()
        };
        let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
        let (query, mars, venus) = (vector(0), vector(1), vector(2));
        println!("dims={} mars={:.4} venus={:.4} usage={}", query.len(), dot(&query, &mars), dot(&query, &venus), body["usage"]);
        assert!(dot(&query, &mars) > dot(&query, &venus));
        assert_eq!(body["model"], model.name);
    }

    // Quitting while a model is still loading used to leave its process running.
    #[tokio::test]
    async fn shutdown_stops_a_model_that_is_still_loading() {
        let root = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-quit-test"));
        std::fs::create_dir_all(&root).unwrap();
        let gguf = root.join("model.gguf");
        std::fs::write(&gguf, "test weights").unwrap();
        let pid_file = root.join("pid");
        let executable = root.join("never-ready");
        std::fs::write(&executable, format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 60\n", pid_file.display())).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let db = Db::new(root.join("test.sqlite"), root.join("store"));
        db.init().unwrap();
        let settings = db.get_settings().unwrap();
        db.save_settings(SaveSettingsRequest {
            host: settings.host, port: settings.port, default_model: None,
            llama_cpp_path: Some(executable.to_string_lossy().into()),
            mlx_python_path: None,
            hf_convert_script_path: settings.hf_convert_script_path,
            allow_non_localhost: false, require_api_key: true,
            inference_defaults: None, max_concurrency: None,
            max_queue_length: None, queue_timeout_secs: None,
        }).unwrap();
        let model = db.import_model(gguf.to_string_lossy().into()).unwrap();
        let runtime = ModelRuntime::new();
        let load = tokio::spawn({
            let (runtime, db) = (runtime.clone(), db.clone());
            async move { runtime.load_model(&db, model.id, None, None, None).await }
        });
        let read_pid = || std::fs::read_to_string(&pid_file).ok().filter(|s| s.ends_with('\n'));
        for _ in 0..500 {
            if read_pid().is_some() { break; }
            sleep(Duration::from_millis(20)).await;
        }
        let pid = read_pid().expect("the model process never started");
        let alive = || std::process::Command::new("kill").args(["-0", pid.trim()])
            .stderr(Stdio::null()).status().unwrap().success();
        assert!(alive());

        runtime.shutdown_all().await;
        assert!(load.await.unwrap().unwrap_err().contains("shutting down"));
        for _ in 0..100 {
            if !alive() { break; }
            sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive(), "the loading model process survived shutdown");
        assert!(runtime.load_model(&db, model.id, None, None, None).await.is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    // Exercise actual child processes and HTTP routing without model downloads or GPU use.
    #[tokio::test]
    async fn mixed_backends_load_route_and_eject_independently() {
        let root = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-runtime-test"));
        let snapshot = root.join("mlx-model");
        std::fs::create_dir_all(&snapshot).unwrap();
        for (name, content) in [
            ("config.json", r#"{"model_type":"llama"}"#),
            ("tokenizer_config.json", "{}"),
            ("tokenizer.json", "{}"),
            ("model.safetensors", "test weights"),
        ] {
            std::fs::write(snapshot.join(name), content).unwrap();
        }
        let gguf = root.join("model.gguf");
        std::fs::write(&gguf, "test weights").unwrap();
        let executable = root.join("fake-runtime");
        std::fs::write(&executable, r#"#!/usr/bin/env python3
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if self.path == '/health' else 404)
        self.end_headers()
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        result = {'id':'test', 'object':'chat.completion', 'created':0, 'model':body.get('model', ''),
                  'choices':[{'index':0, 'message':{'role':'assistant','content':body.get('model', '')}, 'finish_reason':'stop'}],
                  'usage':{'prompt_tokens':1,'completion_tokens':1,'total_tokens':2}}
        self.send_response(200)
        self.send_header('Content-Type','application/json')
        self.end_headers()
        self.wfile.write(json.dumps(result).encode())
HTTPServer(('127.0.0.1', int(sys.argv[sys.argv.index('--port')+1])), Handler).serve_forever()
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let db = Db::new(root.join("test.sqlite"), root.join("store"));
        db.init().unwrap();
        // Existing databases may be initialized repeatedly after migration.
        db.init().unwrap();
        let settings = db.get_settings().unwrap();
        db.save_settings(SaveSettingsRequest {
            host: settings.host, port: settings.port, default_model: None,
            llama_cpp_path: Some(executable.to_string_lossy().into()),
            mlx_python_path: Some(executable.to_string_lossy().into()),
            hf_convert_script_path: settings.hf_convert_script_path,
            allow_non_localhost: false, require_api_key: true,
            inference_defaults: None, max_concurrency: None,
            max_queue_length: None, queue_timeout_secs: None,
        }).unwrap();
        assert_eq!(db.get_settings().unwrap().mlx_python_path.as_deref(), executable.to_str());
        let mlx = db.import_model(snapshot.to_string_lossy().into()).unwrap();
        assert_eq!(mlx.format, "mlx");
        let downloaded = db.import_mlx_from_hf(&snapshot, "mlx-community/test-model").unwrap();
        assert_eq!(downloaded.format, "mlx");
        assert_eq!(downloaded.hf_repo.as_deref(), Some("mlx-community/test-model"));
        assert_eq!(downloaded.id, mlx.id);
        assert_eq!(db.import_model(snapshot.to_string_lossy().into()).unwrap().id, mlx.id);
        let gguf = db.import_model(gguf.to_string_lossy().into()).unwrap();
        let runtime = ModelRuntime::new();
        let (a, b) = tokio::join!(
            runtime.load_model(&db, gguf.id, Some(4096), Some(2), None),
            runtime.load_model(&db, mlx.id, None, None, None),
        );
        a.unwrap(); b.unwrap();
        let statuses = runtime.statuses().await;
        assert_eq!(statuses.iter().filter(|s| s.loaded).count(), 2);
        assert_ne!(statuses[0].port, statuses[1].port);
        let infos = runtime.model_infos().await;
        assert_eq!(infos[&gguf.name].context_length, Some(4096));
        assert_eq!(infos[&mlx.name].context_length, None);
        for (model, expected) in [(&gguf, gguf.name.as_str()), (&mlx, "mlx-model")] {
            let request: ChatCompletionRequest = serde_json::from_value(serde_json::json!({
                "model":model.name,"messages":[{"role":"user","content":"hello"}]
            })).unwrap();
            let result = run_chat(&db, &runtime, request, &TaskOwner::new(1, "test", "test")).await.unwrap();
            assert_eq!(result.output_text, expected);
            assert_eq!(result.response.model, model.name);
        }
        // Simultaneous loads of the same model must reserve different aliases.
        let (a, b) = tokio::join!(
            runtime.load_model(&db, mlx.id, None, None, None),
            runtime.load_model(&db, mlx.id, None, None, None),
        );
        a.unwrap(); b.unwrap();
        assert_eq!(runtime.statuses().await.iter().filter(|s| s.loaded).count(), 4);
        assert!(runtime.endpoint_for(&format!("{}:2", mlx.name)).await.is_ok());
        assert!(runtime.endpoint_for(&format!("{}:3", mlx.name)).await.is_ok());
        assert!(runtime.embeddings_endpoint_for(&mlx.name).await.is_err());
        runtime.eject_model(Some(mlx.name.clone())).await.unwrap();
        assert!(runtime.endpoint_for(&mlx.name).await.is_err());
        assert!(runtime.endpoint_for(&gguf.name).await.is_ok());
        runtime.eject_model(None).await.unwrap();
        assert!(runtime.statuses().await.is_empty());
        db.delete_model(mlx.id).unwrap();
        assert!(snapshot.join("model.safetensors").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[tokio::test]
    async fn queue_snapshot_shows_own_requests_with_their_position() {
        let runtime = ModelRuntime::new();
        let alice = TaskOwner::new(1, "web", "/app/chat");
        let bob = TaskOwner::new(2, "llm_abc", "/v1/chat/completions");
        let running = runtime.acquire_slot("m", &bob, QueueLimits::default()).await.unwrap();
        let (rt, o) = (runtime.clone(), bob.clone());
        let bob_queued = tokio::spawn(async move { rt.acquire_slot("m", &o, QueueLimits::default()).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let (rt, o) = (runtime.clone(), alice.clone());
        let alice_queued = tokio::spawn(async move { rt.acquire_slot("m", &o, QueueLimits::default()).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Alice sees only her own request, second in line, plus the model's totals.
        let snap = runtime.queue_snapshot(1, false).await;
        assert_eq!(snap.tasks.len(), 1);
        assert_eq!(snap.tasks[0].state, "queued");
        assert_eq!(snap.tasks[0].position, Some(2));
        assert_eq!(snap.models.len(), 1);
        assert_eq!((snap.models[0].running, snap.models[0].queued, snap.models[0].slots), (1, 2, 1));

        // An admin view includes everyone.
        assert_eq!(runtime.queue_snapshot(99, true).await.tasks.len(), 3);

        // When the running request finishes, the queue moves up.
        drop(running);
        let bob_slot = tokio::time::timeout(Duration::from_secs(2), bob_queued).await.unwrap().unwrap();
        let snap = runtime.queue_snapshot(1, false).await;
        assert_eq!(snap.tasks[0].position, Some(1));

        // A request dropped while queued leaves the queue.
        alice_queued.abort();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(runtime.queue_snapshot(1, false).await.tasks.is_empty());
        drop(bob_slot);
        assert!(runtime.queue_snapshot(2, false).await.models.is_empty());
    }
}
