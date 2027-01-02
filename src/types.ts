export type Page = 'dashboard' | 'chat' | 'models' | 'logs' | 'queue' | 'skills' | 'admin' | 'pricing' | 'profile' | 'settings' | 'cli';
export type UserAccount = { id: number; uid: string; username: string; display_name: string; role: 'admin' | 'user'; enabled: boolean; created_at: number; must_change_password?: boolean; deleted?: boolean };
export type TemporaryPassword = { password: string; expires_at: number };
export type RecoveryCodeStatus = { remaining: number; total: number; generated_at: number | null };
export type RecoveryResetResult = { remaining_codes: number };
export type AuthEventRecord = { id: number; user_id: number | null; username: string; event: string; actor: string | null; source: string; created_at: number };
export type LoginResult = { user: UserAccount; api_key: string | null };
export type ApiKeyRecord = { id: number; user_id: number; username: string | null; display_name: string | null; label: string; key_prefix: string; enabled: boolean; created_at: number };
export type BackupRecord = { path: string; name: string; size_bytes: number; created_at: number };
export type BackupList = { default_folder: string; backups: BackupRecord[] };
/** Limits of one user or API key and the tokens it has used. `null` means no limit. */
/** null means nothing is set; for one user that leaves the default for every user, and 0 means no limit. Costs are US dollars. */
export type LimitValues = { requests_per_minute: number | null; tokens_per_day: number | null; tokens_per_month: number | null; cost_per_day: number | null; cost_per_month: number | null };
/** The limits that apply, with the default for every user filled in; `own` holds only what was set here. */
export type UsageLimit = LimitValues & { scope: 'user' | 'key'; target_id: number; own: LimitValues; tokens_today: number; tokens_this_month: number; cost_today: number; cost_this_month: number; unpriced_tokens_this_month: number };
/** What one user has used so far, with their limits. The names are null for anonymous requests. */
export type UserUsage = UsageLimit & { username: string | null; display_name: string | null };
export type CreatedApiKey = { record: ApiKeyRecord; secret: string };
export type ModelRecord = { id: number; name: string; path: string; size_bytes: number; format: string; status: string; context_length_max: number | null; created_at: number; hf_repo: string | null; model_type: string | null; mmproj_path: string | null; pooling_type: string | null; domain: string | null; reasoning: ReasoningInfo | null; reads_images: boolean };
/** `none` turns thinking off. */
export type ReasoningEffort = 'none' | 'minimal' | 'low' | 'medium' | 'high' | 'xhigh' | 'max';
/** What a loaded model's chat template offers. No `levels` = thinking is only on or off; no `toggle` = it cannot be turned off. */
/** How a model thinks, read from its files (`model_info.rs`). */
export type ReasoningInfo = { supported: boolean; levels: ReasoningEffort[]; can_disable: boolean; default_effort: ReasoningEffort | null; default_enabled: boolean | null };
export type ReasoningSupport = { levels: ReasoningEffort[]; toggle: string | null };
export type ModelLoadSettings = { temperature: number; limit_response_length: boolean; max_tokens: number | null; context_overflow: string; stop_strings: string[]; top_k: number | null; repeat_penalty_enabled: boolean; repeat_penalty: number | null; presence_penalty_enabled: boolean; presence_penalty: number | null; top_p_enabled: boolean; top_p: number | null; min_p_enabled: boolean; min_p: number | null; enable_embeddings: boolean; pooling: string | null; lifetime_secs: number | null; reasoning_effort: ReasoningEffort | null; flash_attention: string | null; cache_reuse: number | null; cache_type_k: string | null; cache_type_v: string | null; draft_model_id: number | null; draft_max: number | null; cache_ttl_secs: number | null; cache_ram_mib: number | null; kv_bits: number | null; ssd_cache_gb: number | null; ple_on_ssd: boolean; prompt_batch_size: number | null; load_mode: string | null; lazy_tensors: boolean; ctx_checkpoints: number | null; sleep_idle_secs: number | null; draft_cache_type: string | null; n_gpu_layers: number | null; n_cpu_moe: number | null; kv_on_cpu: boolean; compact_percent: number | null; parallel: number | null };
export type LoadedModelStatus = { loaded: boolean; loading: boolean; busy: boolean; model_id: number | null; model_name: string | null; model_type: string | null; mmproj_path: string | null; port: number | null; context_length: number | null; n_threads: number | null; load_settings: ModelLoadSettings | null; reasoning?: ReasoningSupport | null; reads_images: boolean; error: string | null };
export type InferenceParams = { temperature?: number; max_tokens?: number; top_p?: number; top_k?: number; min_p?: number; repeat_penalty?: number; presence_penalty?: number; stop?: string[]; reasoning_effort?: ReasoningEffort };
export type SettingsRecord = { host: string; port: number; default_model: string | null; llama_cpp_path: string | null; mlx_python_path?: string | null; hf_convert_script_path: string | null; allow_non_localhost: boolean; require_api_key: boolean; inference_defaults?: InferenceParams | null; max_concurrency?: number | null; max_queue_length?: number | null; queue_timeout_secs?: number | null };
/** A SKILL.md instruction pack; `instructions` is the text after the front matter. */
export type SkillRecord = { id: number; name: string; description: string; content: string; instructions: string; created_at: number; updated_at: number };
export type AppStorageDirs = { app_data_dir: string; database_path: string; model_store_dir: string; session_store_dir: string; hf_cache_dir: string; log_dir: string; ca_cert_path: string };
export type QueueTask = { id: number; model: string; state: 'queued' | 'running'; position: number | null; user_id: number; username: string | null; source: string; endpoint: string; enqueued_at: number; started_at: number | null };
export type QueueModelSummary = { model: string; running: number; queued: number; slots: number };
export type QueueSnapshot = { tasks: QueueTask[]; models: QueueModelSummary[]; now: number };
export type ServerStatus = { state: string; host: string; port: number; error: string | null };
export type TrayServer = { status: ServerStatus; remote_access: boolean; require_api_key: boolean; max_concurrency: number; max_queue_length: number | null; queue_timeout_secs: number | null };
export type TrayModel = { name: string; model_type: string | null; loading: boolean; loaded: boolean; busy: boolean; port: number | null; context_length: number | null; n_threads: number | null; vision: boolean; load_settings: ModelLoadSettings | null; draft_model_name: string | null; error: string | null };
export type TraySnapshot = { server: TrayServer; models: TrayModel[]; queue: QueueModelSummary[] };
/** Part of the logs; `input_text` and `output_text` of its records are empty (`get_log` returns them). */
export type LogPage = { logs: RequestLogRecord[]; total: number; matched: number; users: string[]; models: string[]; endpoints: string[] };
export type RequestLogRecord = { id: number; user_id: number; username: string | null; display_name: string | null; api_key_prefix: string; endpoint: string; model: string | null; input_text: string; output_text: string; input_tokens: number; output_tokens: number; status_code: number; error_message: string | null; created_at: number; cached_tokens: number | null; tokens_per_second: number | null };
export type TokenUsagePoint = { day: string; input_tokens: number; output_tokens: number; total_tokens: number; requests: number };
export type ModelDailyUsagePoint = { day: string; model: string; total_tokens: number };
export type UsageDetailModel = { model: string; requests: number; input_tokens: number; output_tokens: number; errors: number; avg_tokens_per_second: number | null; last_used: number };
export type UsageDetailRequest = { id: number; created_at: number; model: string; user_id: number; username: string | null; display_name: string | null; endpoint: string; api_key_prefix: string; input_tokens: number; output_tokens: number; status_code: number; tokens_per_second: number | null };
export type UsageDetail = { request_count: number; input_tokens: number; output_tokens: number; error_count: number; avg_tokens_per_second: number | null; available_models: string[]; model_usage: UsageDetailModel[]; daily_usage: TokenUsagePoint[]; requests: UsageDetailRequest[]; request_match_count: number; request_users: Array<{ id: number; name: string }>; request_endpoints: string[] };
export type RequestStatusFilter = 'all' | 'ok' | 'error';
export type UsageDetailFilter = { scope: DashboardScope; start_ts: number | null; end_ts: number | null; filter_user_id: number | null; models: string[]; search: string; request_model?: string | null; request_user_id?: number | null; request_endpoint?: string | null; request_status?: RequestStatusFilter | null };
export type DashboardSummary = { request_count: number; input_tokens: number; output_tokens: number; model_usage: Array<{ model: string; requests: number; input_tokens: number; output_tokens: number }>; daily_usage: TokenUsagePoint[]; model_daily_usage: ModelDailyUsagePoint[]; cost: CostSummary };
/** Logged tokens at the current model prices, in US dollars; `unpriced` models are not in the total. */
export type CostSummary = { total: number; input: number; output: number; priced_requests: number; priced_models: number; unpriced: Array<{ model: string; tokens: number }>; daily: Array<{ day: string; input: number; output: number; cost: number }>; models: ModelCost[]; model_daily: Array<{ day: string; model: string; cost: number }> };
/** Costs mean nothing while `priced` is false. */
export type ModelCost = { model: string; requests: number; priced: boolean; input: number; output: number };
/** Prices are US dollars per million tokens; null means no price is set (0 means free). */
export type ModelPriceRecord = { model: string; imported: boolean; requests: number; input_tokens: number; output_tokens: number; input_per_million: number | null; output_per_million: number | null; updated_at: number | null; hidden: boolean };
export type DashboardScope = 'all' | 'mine';
export type TimeRange = 'all' | 'today' | '7d' | '30d' | 'custom';
export type HuggingFaceModel = { id?: string; modelId?: string; author?: string; downloads?: number; likes?: number; tags?: string[]; pipeline_tag?: string; config?: Record<string, unknown>; cardData?: Record<string, unknown>; siblings?: HuggingFaceFile[]; lastModified?: string; gguf?: { total?: number; context_length?: number; architecture?: string }; safetensors?: { total?: number } };
export type HuggingFaceFile = { rfilename?: string; size?: number; lfs?: { size?: number } };
export type HuggingFaceRepoFileRequest = { name: string; size: number | null };
export type HfFormatFilter = 'all' | 'gguf' | 'mlx' | 'transformer';
/** One model in the download queue. `error` on a finished one says which extra file is missing. */
export type DownloadJob = { id: number; key: string; label: string; repo: string; kind: 'gguf' | 'mlx' | 'convert'; status: 'queued' | 'downloading' | 'converting' | 'done' | 'failed' | 'cancelled'; file_name: string; downloaded_bytes: number; total_bytes: number | null; error: string | null; model_id: number | null; draft_model_id: number | null };
export type ChatGroup = { id: string; name: string };
export type SystemMemory = { total_bytes: number; available_bytes: number };
