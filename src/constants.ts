import type { ModelLoadSettings, Page, TimeRange } from './types';

// Options for the time range segmented control (Overview and Usage detail).
export const timeRangeOptions: Array<{ value: TimeRange; label: string }> = [
  { value: 'today', label: 'Today' },
  { value: '7d', label: '7D' },
  { value: '30d', label: '30D' },
  { value: 'all', label: 'All' },
  { value: 'custom', label: 'Custom' },
];

export const pageLabels: Array<[Page, string]> = [
  ['dashboard', 'Dashboard'],
  ['chat', 'Chat'],
  ['models', 'Server & models'],
  ['logs', 'Logs'],
  ['queue', 'Queue'],
  ['skills', 'Skills'],
  ['admin', 'Users & keys'],
  ['pricing', 'Model pricing'],
  ['cli', 'CLI'],
  ['profile', 'Profile'],
  ['settings', 'Settings'],
];

export const ANTHROPIC_MODELS = [
  { value: 'claude-opus-4-6', label: 'Claude Opus 4.6' },
  { value: 'claude-sonnet-4-6', label: 'Claude Sonnet 4.6' },
  { value: 'claude-haiku-4-5-20251001', label: 'Claude Haiku 4.5' },
];

export const shownNumberOptions = ['10', '25', '50', '100'];

export const passwordPolicyText = 'At least 12 characters with uppercase, lowercase, number, and symbol.';

export const defaultModelLoadSettings: ModelLoadSettings = {
  temperature: 0.8,
  limit_response_length: false,
  max_tokens: 2048,
  context_overflow: 'truncate_middle',
  stop_strings: [],
  top_k: 40,
  repeat_penalty_enabled: true,
  repeat_penalty: 1.1,
  presence_penalty_enabled: false,
  presence_penalty: 0,
  top_p_enabled: true,
  top_p: 0.95,
  min_p_enabled: true,
  min_p: 0.05,
  enable_embeddings: false,
  pooling: null,
  lifetime_secs: null,
  reasoning_effort: null,
  flash_attention: null,
  cache_reuse: 256,
  cache_type_k: null,
  cache_type_v: null,
  draft_model_id: null,
  draft_max: null,
  cache_ttl_secs: null,
  cache_ram_mib: null,
  kv_bits: null,
  ssd_cache_gb: null,
  ple_on_ssd: false,
  prompt_batch_size: null,
  load_mode: null,
  lazy_tensors: false,
  ctx_checkpoints: null,
  sleep_idle_secs: null,
  draft_cache_type: null,
  n_gpu_layers: null,
  n_cpu_moe: null,
  kv_on_cpu: false,
  compact_percent: null,
  parallel: null,
};

// Instrument palette: amber first, then hues that stay apart on graphite.
export const modelChartColors = ['#ffb547', '#5cc8e0', '#c49bff', '#7fd88f', '#ff8a6b', '#f2e05c', '#6f9cff', '#ff7ab8', '#b6e36a', '#4fd1b0'];

export const MAX_CHAT_ATTACHMENT_BYTES = 2 * 1024 * 1024;
