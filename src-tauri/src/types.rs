use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserAccount {
    pub id: i64,
    pub uid: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub enabled: bool,
    pub created_at: i64,
    /// Set after an admin issues a temporary password; the user must pick a new password
    /// before they can sign in.
    #[serde(default)]
    pub must_change_password: bool,
    /// The account is gone; the row stays so its usage and request logs keep their owner.
    #[serde(default)]
    pub deleted: bool,
}

/// Change a password by proving the current one (used after signing in with a temporary
/// password).
#[derive(Debug, Clone, Deserialize)]
pub struct ChangePasswordRequest {
    pub username: String,
    pub current_password: String,
    pub new_password: String,
}

/// Reset a forgotten password with one of the account's recovery codes.
#[derive(Debug, Clone, Deserialize)]
pub struct RecoveryResetRequest {
    pub username: String,
    pub code: String,
    pub new_password: String,
}

/// Reset an admin password from the desktop app on the computer that runs LLMeter.
#[derive(Debug, Clone, Deserialize)]
pub struct LocalResetRequest {
    pub username: String,
    pub new_password: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TemporaryPassword {
    pub password: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoveryCodeStatus {
    pub remaining: i64,
    pub total: i64,
    pub generated_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoveryResetResult {
    pub remaining_codes: i64,
}

/// One entry of the password and recovery audit log.
#[derive(Debug, Clone, Serialize)]
pub struct AuthEventRecord {
    pub id: i64,
    pub user_id: Option<i64>,
    pub username: String,
    pub event: String,
    pub actor: Option<String>,
    pub source: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetupState {
    pub needs_setup: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetupAdminRequest {
    pub username: String,
    pub display_name: String,
    pub password: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResult {
    pub user: UserAccount,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    pub id: i64,
    pub user_id: i64,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub label: String,
    pub key_prefix: String,
    pub enabled: bool,
    pub created_at: i64,
}

/// One backup file (`backup.rs`).
#[derive(Debug, Clone, Serialize)]
pub struct BackupRecord {
    pub path: String,
    pub name: String,
    pub size_bytes: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupList {
    pub default_folder: String,
    pub backups: Vec<BackupRecord>,
}

/// Target of the limits every user has unless their own say otherwise.
pub const EVERY_USER: i64 = -1;
/// The user that requests without an API key belong to.
pub const ANONYMOUS_USER: i64 = 0;

/// `None` means nothing is set. For a user that leaves the limit of `EVERY_USER`, and 0 means no limit.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LimitValues {
    pub requests_per_minute: Option<i64>,
    pub tokens_per_day: Option<i64>,
    pub tokens_per_month: Option<i64>,
    /// US dollars at the current model prices.
    pub cost_per_day: Option<f64>,
    pub cost_per_month: Option<f64>,
}

/// Limits of one user or API key (`limits.rs`) and what it has used.
#[derive(Debug, Clone, Serialize)]
pub struct UsageLimit {
    /// "user" or "key".
    pub scope: String,
    /// The API key's id, the user's id, `ANONYMOUS_USER` or `EVERY_USER`.
    pub target_id: i64,
    /// The limits that apply. `None` means no limit.
    #[serde(flatten)]
    pub values: LimitValues,
    /// The limits as they were set, without those of `EVERY_USER`.
    pub own: LimitValues,
    pub tokens_today: i64,
    pub tokens_this_month: i64,
    pub cost_today: f64,
    pub cost_this_month: f64,
    /// Tokens this month of models without a price; the costs leave them out.
    pub unpriced_tokens_this_month: i64,
}

/// What one user has used so far, with the limits that apply. The names are `None` for `ANONYMOUS_USER`.
#[derive(Debug, Clone, Serialize)]
pub struct UserUsage {
    pub username: Option<String>,
    pub display_name: Option<String>,
    #[serde(flatten)]
    pub usage: UsageLimit,
}

/// Replaces the limits of a user or API key; none at all removes them.
#[derive(Debug, Clone, Deserialize)]
pub struct SetUsageLimitRequest {
    pub scope: String,
    pub target_id: i64,
    #[serde(flatten)]
    pub values: LimitValues,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatedApiKey {
    pub record: ApiKeyRecord,
    pub secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRecord {
    pub id: i64,
    pub name: String,
    pub path: String,
    pub size_bytes: i64,
    pub format: String,
    pub status: String,
    pub context_length_max: Option<u32>,
    pub created_at: i64,
    pub hf_repo: Option<String>,
    pub model_type: Option<String>,
    pub mmproj_path: Option<String>,
    pub pooling_type: Option<String>,
    /// What the model is for: llm, vlm, embedding, reranker or audio. Filled in when models
    /// are listed (`model_runtime::model_domain`), not stored.
    #[serde(default)]
    pub domain: Option<String>,
    /// Thinking options read from the model's files, loaded or not. Filled in with `domain`.
    /// `None` = no chat template found, so unknown.
    #[serde(default)]
    pub reasoning: Option<crate::model_info::ReasoningInfo>,
    /// Whether it reads images when LLMeter runs it (`model_runtime::reads_images`). Filled in with `domain`.
    #[serde(default)]
    pub reads_images: bool,
}

/// One request in a model's queue, as shown on the Queue page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueTask {
    pub id: u64,
    pub model: String,
    /// "queued" or "running".
    pub state: String,
    /// 1-based place in the model's waiting line; None while running.
    pub position: Option<usize>,
    pub user_id: i64,
    /// Filled in for admins viewing everyone's requests.
    pub username: Option<String>,
    pub source: String,
    pub endpoint: String,
    pub enqueued_at: i64,
    pub started_at: Option<i64>,
}

/// How busy a model with requests in flight is, without saying whose requests they are.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueModelSummary {
    pub model: String,
    pub running: usize,
    pub queued: usize,
    /// How many requests the model runs at once.
    pub slots: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueSnapshot {
    pub tasks: Vec<QueueTask>,
    pub models: Vec<QueueModelSummary>,
    /// Server time, so the page can show waiting times without trusting the client clock.
    pub now: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedModelStatus {
    pub loaded: bool,
    pub loading: bool,
    pub busy: bool,
    pub model_id: Option<i64>,
    pub model_name: Option<String>,
    pub model_type: Option<String>,
    pub mmproj_path: Option<String>,
    pub port: Option<u16>,
    pub context_length: Option<u32>,
    pub n_threads: Option<u32>,
    pub load_settings: Option<ModelLoadSettings>,
    /// Reasoning options of the model's chat template. `None` = not a thinking model.
    pub reasoning: Option<crate::reasoning::ReasoningSupport>,
    pub reads_images: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelLoadSettings {
    pub temperature: f32,
    pub limit_response_length: bool,
    pub max_tokens: Option<u32>,
    pub context_overflow: String,
    pub stop_strings: Vec<String>,
    pub top_k: Option<u32>,
    pub repeat_penalty_enabled: bool,
    pub repeat_penalty: Option<f32>,
    pub presence_penalty_enabled: bool,
    pub presence_penalty: Option<f32>,
    pub top_p_enabled: bool,
    pub top_p: Option<f32>,
    pub min_p_enabled: bool,
    pub min_p: Option<f32>,
    #[serde(default)]
    pub enable_embeddings: bool,
    #[serde(default)]
    pub pooling: Option<String>,
    #[serde(default)]
    pub lifetime_secs: Option<u32>,
    /// Reasoning effort for requests that do not set one. `None` = the model's own default.
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    // --- Acceleration (llama.cpp only unless the field says otherwise) ---
    /// Flash attention: "auto" (llama.cpp default), "on" or "off".
    #[serde(default)]
    pub flash_attention: Option<String>,
    /// `--cache-reuse N`: min chunk size for reusing a cached prompt prefix. `None`/0 = off.
    #[serde(default = "default_cache_reuse")]
    pub cache_reuse: Option<u32>,
    /// KV cache data type for K (`--cache-type-k`), e.g. "q8_0". `None` = f16.
    #[serde(default)]
    pub cache_type_k: Option<String>,
    /// KV cache data type for V (`--cache-type-v`). Quantized V needs flash attention.
    #[serde(default)]
    pub cache_type_v: Option<String>,
    /// Imported GGUF model used as the speculative-decoding draft (`-md`).
    #[serde(default)]
    pub draft_model_id: Option<i64>,
    /// Max tokens the draft model proposes per step.
    #[serde(default)]
    pub draft_max: Option<u32>,
    /// Erase the KV cache of every slot after this many idle seconds. `None` = keep.
    #[serde(default)]
    pub cache_ttl_secs: Option<u32>,
    /// Prompt cache limit in MiB: `--cache-ram` (llama.cpp) or oMLX's in-memory cache of finished prompts.
    /// `None` = the engine's default (oMLX: 0, only on disk), -1 = no limit (llama.cpp).
    #[serde(default)]
    pub cache_ram_mib: Option<i32>,
    // --- Memory ---
    /// oMLX TurboQuant: compress the KV cache to this many bits (8, 6, 4, 3 or 2). `None` = off.
    #[serde(default)]
    pub kv_bits: Option<u32>,
    /// Disk space in GB for oMLX's cache of finished prompts. `None` = `omlx::DEFAULT_SSD_CACHE_GB`.
    #[serde(default)]
    pub ssd_cache_gb: Option<u32>,
    /// oMLX `qwen4_ple_ssd_offload`: read Qwen4's n-gram table from disk instead of keeping it in memory.
    #[serde(default)]
    pub ple_on_ssd: bool,
    /// Prompt tokens processed at once: llama.cpp `--ubatch-size`. Smaller needs less working memory.
    #[serde(default)]
    pub prompt_batch_size: Option<u32>,
    /// How llama.cpp reads the weights: "mmap", "none" or "mlock". `None` = llama.cpp decides.
    #[serde(default)]
    pub load_mode: Option<String>,
    /// `--lazy-mode on`: read per-layer embeddings from disk on demand (needs mmap).
    #[serde(default)]
    pub lazy_tensors: bool,
    /// `--ctx-checkpoints`: saved states per slot for sliding-window and hybrid models.
    #[serde(default)]
    pub ctx_checkpoints: Option<u32>,
    /// `--sleep-idle-seconds`: free the weights and KV cache when idle; the next request reloads them.
    #[serde(default)]
    pub sleep_idle_secs: Option<u32>,
    /// KV cache type (K and V) of the draft model.
    #[serde(default)]
    pub draft_cache_type: Option<String>,
    /// `--n-gpu-layers`. `None` = llama.cpp fits as many as it can.
    #[serde(default)]
    pub n_gpu_layers: Option<u32>,
    /// `--n-cpu-moe`: keep the MoE experts of the first N layers in system RAM.
    #[serde(default)]
    pub n_cpu_moe: Option<u32>,
    /// `--no-kv-offload`: keep the KV cache in system RAM instead of on the GPU.
    #[serde(default)]
    pub kv_on_cpu: bool,
    /// Summarize older messages when a chat fills this percent of the context window (see
    /// `compact.rs`; llama.cpp and MLX). `None` (null) = off; left out = on at the default.
    #[serde(default = "default_compact_percent")]
    pub compact_percent: Option<u32>,
    /// Requests this model answers at the same time, batched together by the engine.
    /// `None` = Parallel requests in Settings.
    #[serde(default)]
    pub parallel: Option<u32>,
}

fn default_compact_percent() -> Option<u32> {
    Some(crate::compact::DEFAULT_PERCENT)
}

impl ModelLoadSettings {
    /// Request slots for this load.
    pub fn slots(settings: Option<&Self>, global: &SettingsRecord) -> usize {
        settings.and_then(|s| s.parallel).map_or_else(|| global.concurrency(), |n| n.clamp(1, 16) as usize)
    }
}

fn default_cache_reuse() -> Option<u32> {
    Some(256)
}

pub const LOAD_MODES: &[&str] = &["mmap", "none", "mlock"];
/// Whole bit widths of oMLX's TurboQuant.
pub const MLX_KV_BITS: &[u32] = &[8, 6, 4, 3, 2];
pub const KV_CACHE_TYPES: &[&str] = &["f16", "q8_0", "q5_1", "q5_0", "q4_1", "q4_0"];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InferenceParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsRecord {
    pub host: String,
    pub port: u16,
    pub default_model: Option<String>,
    pub llama_cpp_path: Option<String>,
    pub mlx_python_path: Option<String>,
    pub hf_convert_script_path: Option<String>,
    pub allow_non_localhost: bool,
    pub require_api_key: bool,
    pub inference_defaults: Option<InferenceParams>,
    /// Requests one llama.cpp model handles at once; the rest queue. Unset means 1.
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    /// Requests that may wait per model before new ones get 429. Unset means
    /// `DEFAULT_MAX_QUEUE_LENGTH`; 0 means no limit.
    #[serde(default)]
    pub max_queue_length: Option<u32>,
    /// Seconds a request may wait for a slot before it fails with 503. Unset means
    /// `DEFAULT_QUEUE_TIMEOUT_SECS`; 0 means wait forever.
    #[serde(default)]
    pub queue_timeout_secs: Option<u32>,
}

pub const DEFAULT_MAX_QUEUE_LENGTH: u32 = 32;
pub const DEFAULT_QUEUE_TIMEOUT_SECS: u32 = 600;

impl SettingsRecord {
    pub fn concurrency(&self) -> usize {
        self.max_concurrency.unwrap_or(1).clamp(1, 16) as usize
    }

    pub fn queue_limits(&self) -> crate::model_runtime::QueueLimits {
        let max_waiting = self.max_queue_length.unwrap_or(DEFAULT_MAX_QUEUE_LENGTH);
        let max_wait = self.queue_timeout_secs.unwrap_or(DEFAULT_QUEUE_TIMEOUT_SECS);
        crate::model_runtime::QueueLimits {
            max_waiting: (max_waiting > 0).then_some(max_waiting as usize),
            max_wait: (max_wait > 0).then(|| std::time::Duration::from_secs(max_wait as u64)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStorageDirs {
    pub app_data_dir: String,
    pub database_path: String,
    pub model_store_dir: String,
    pub session_store_dir: String,
    pub hf_cache_dir: String,
    pub log_dir: String,
    /// Made the first time the server accepts other computers.
    pub ca_cert_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatGroupRecord {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessageRecord {
    pub role: String,
    pub content: String,
    /// Files the user attached, as the Chat page describes them (`ChatMsgAttachment`). Their
    /// contents are separate files, see `chat_files.rs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<serde_json::Value>,
    pub timestamp: Option<i64>,
    /// Reply stats shown under an assistant message (model, tokens, speed, timing, stop
    /// reason). Kept as opaque JSON so the frontend can add fields without a Rust change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
}

/// A file attached in Chat, with its content (`chat_files.rs`).
#[derive(Debug, Serialize, Deserialize)]
pub struct ChatAttachmentFile {
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub kind: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionMeta {
    pub id: String,
    pub title: String,
    pub model: String,
    pub system_prompt: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A chat as its file holds it (`chat_store.rs`).
#[derive(Debug, Serialize, Deserialize)]
pub struct ChatSessionRecord {
    #[serde(flatten)]
    pub meta: ChatSessionMeta,
    pub messages: Vec<ChatMessageRecord>,
}

/// A chat in the list. It has no `messages` field, so a browser tab still running an older page
/// cannot take it for an empty chat and save it like that.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionSummary {
    #[serde(flatten)]
    pub meta: ChatSessionMeta,
    pub token_estimate: u64,
}

/// A chat as a client saves it: `messages` replace the stored ones from `message_start` on.
/// Without `messages`, the stored ones stay.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionChange {
    #[serde(flatten)]
    pub meta: ChatSessionMeta,
    pub messages: Option<Vec<ChatMessageRecord>>,
    #[serde(default)]
    pub message_start: usize,
}

/// Some messages of a chat; `message_start` is the index of the first one.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessagePage {
    pub messages: Vec<ChatMessageRecord>,
    pub message_start: usize,
    /// Token estimate of the messages before `message_start`.
    pub earlier_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestLogRecord {
    pub id: i64,
    pub user_id: i64,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub api_key_prefix: String,
    pub endpoint: String,
    pub model: Option<String>,
    pub input_text: String,
    pub output_text: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub status_code: i64,
    pub error_message: Option<String>,
    pub created_at: i64,
    /// Prompt tokens served from the KV cache (llama.cpp `timings.cache_n`).
    #[serde(default)]
    pub cached_tokens: Option<i64>,
    /// Generation speed reported by the runtime, or output tokens / wall time.
    #[serde(default)]
    pub tokens_per_second: Option<f64>,
}

/// Which part of the request logs to list. Every filter covers all records, not only the listed ones.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LogFilter {
    pub search: Option<String>,
    /// Username, or the display name when there is none.
    pub user: Option<String>,
    pub model: Option<String>,
    pub endpoint: Option<String>,
    /// `ok` (below 400) or `error`.
    pub status: Option<String>,
    #[serde(default)]
    pub offset: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogPage {
    /// Newest first. `input_text` and `output_text` are empty: one record can hold over a
    /// megabyte, so they are read one at a time with `Db::get_log`.
    pub logs: Vec<RequestLogRecord>,
    /// Records the requester may see, and how many of them pass the search and filters.
    pub total: i64,
    pub matched: i64,
    pub users: Vec<String>,
    pub models: Vec<String>,
    pub endpoints: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    pub state: String,
    pub host: String,
    pub port: u16,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardSummary {
    pub request_count: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub model_usage: Vec<ModelUsage>,
    pub daily_usage: Vec<TokenUsagePoint>,
    pub model_daily_usage: Vec<ModelDailyUsagePoint>,
    pub cost: CostSummary,
}

/// What the logged tokens cost at the current model prices, in US dollars. Covers requests
/// the model answered (failed ones are free). Output includes thinking tokens.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CostSummary {
    pub total: f64,
    pub input: f64,
    pub output: f64,
    /// Requests and models the total covers.
    pub priced_requests: i64,
    pub priced_models: i64,
    /// Models with tokens in range but no price; their tokens are not in the total.
    pub unpriced: Vec<UnpricedUsage>,
    pub daily: Vec<DailyCost>,
    /// Every model with answered requests in range, highest cost first, unpriced ones last.
    pub models: Vec<ModelCost>,
    pub model_daily: Vec<ModelDailyCost>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelCost {
    pub model: String,
    pub requests: i64,
    /// False when the model has no price; its costs are then meaningless zeros.
    pub priced: bool,
    pub input: f64,
    pub output: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDailyCost {
    pub day: String,
    pub model: String,
    pub cost: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnpricedUsage {
    pub model: String,
    pub tokens: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyCost {
    pub day: String,
    pub input: f64,
    pub output: f64,
    pub cost: f64,
}

/// A row of the Model pricing page. Prices are US dollars per million tokens; both are
/// `None` while the model has no price (0 means free).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelPriceRecord {
    pub model: String,
    pub imported: bool,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub input_per_million: Option<f64>,
    pub output_per_million: Option<f64>,
    pub updated_at: Option<i64>,
    /// Hidden on the Model pricing page. The price still counts.
    pub hidden: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetModelPriceRequest {
    pub model: String,
    /// Leave both out to remove the price.
    pub input_per_million: Option<f64>,
    pub output_per_million: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelUsage {
    pub model: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenUsagePoint {
    pub day: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub requests: i64,
}

/// Filters for the Overview "Usage detail" view. Empty `models` means every model.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UsageDetailFilter {
    pub scope: Option<String>,
    pub start_ts: Option<i64>,
    pub end_ts: Option<i64>,
    pub filter_user_id: Option<i64>,
    #[serde(default)]
    pub models: Vec<String>,
    pub search: Option<String>,
    /// Filters for the Requests table only; the totals, donuts and trend ignore them.
    pub request_model: Option<String>,
    pub request_user_id: Option<i64>,
    pub request_endpoint: Option<String>,
    /// "ok" (status below 400) or "error" (400 and up); anything else means every status.
    pub request_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageDetailModel {
    pub model: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub errors: i64,
    pub avg_tokens_per_second: Option<f64>,
    pub last_used: i64,
}

/// One request row of the detail view, without prompt or reply text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageDetailRequest {
    pub id: i64,
    pub created_at: i64,
    pub model: String,
    pub user_id: i64,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub endpoint: String,
    pub api_key_prefix: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub status_code: i64,
    pub tokens_per_second: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageDetail {
    pub request_count: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub error_count: i64,
    pub avg_tokens_per_second: Option<f64>,
    /// Every model in range (before the model filter), so the picker can list them.
    pub available_models: Vec<String>,
    pub model_usage: Vec<UsageDetailModel>,
    pub daily_usage: Vec<TokenUsagePoint>,
    /// Newest first after the Requests table filters, at most `USAGE_DETAIL_ROW_LIMIT` rows;
    /// `request_match_count` is how many rows matched those filters.
    pub requests: Vec<UsageDetailRequest>,
    pub request_match_count: i64,
    /// Choices for the Requests table filters, taken from the rows before those filters.
    pub request_users: Vec<UsageDetailUser>,
    pub request_endpoints: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageDetailUser {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDailyUsagePoint {
    pub day: String,
    pub model: String,
    pub total_tokens: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateUserRequest {
    pub username: String,
    pub display_name: String,
    pub password: String,
    pub role: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateUserRequest {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub enabled: bool,
    pub password: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveSettingsRequest {
    pub host: String,
    pub port: u16,
    pub default_model: Option<String>,
    pub llama_cpp_path: Option<String>,
    pub mlx_python_path: Option<String>,
    pub hf_convert_script_path: Option<String>,
    pub allow_non_localhost: bool,
    pub require_api_key: bool,
    pub inference_defaults: Option<InferenceParams>,
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    #[serde(default)]
    pub max_queue_length: Option<u32>,
    #[serde(default)]
    pub queue_timeout_secs: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HuggingFaceRepoFileRequest {
    pub name: String,
    pub size: Option<u64>,
}

/// One local model's measured decode speed (`Db::speed_calibration`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeedSample {
    pub model: String,
    pub format: String,
    pub size_bytes: i64,
    pub median_tokens_per_second: f64,
    pub samples: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_chat_messages_keep_their_attachments() {
        let sent = serde_json::json!({ "role": "user", "content": "hi", "timestamp": 1,
            "attachments": [{ "name": "a.png", "mime": "image/png", "size": 4, "kind": "image", "file": "abc.png" }] });
        let saved: ChatMessageRecord = serde_json::from_value(sent.clone()).unwrap();
        assert_eq!(serde_json::to_value(saved).unwrap(), sent);
    }
}
