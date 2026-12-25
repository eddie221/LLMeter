// Whether a Hugging Face model runs on this machine, before it is downloaded.
//
// Memory = weights + KV cache at a context length + runtime buffers, against the memory a
// model may occupy here (`get_hardware_profile`). Decode speed = efficiency x bandwidth /
// bytes read per token, with the efficiency calibrated from this machine's request logs
// (`get_speed_calibration`). Structure comes from the GGUF header (read with an HTTP Range
// request, no download) or the repo's config.json (MLX and plain Transformers repos).
// The design is in the "LLMeter model fit" doc; numbers here are estimates, not benchmarks.

export type HardwareProfile = {
  os: string;
  arch: string;
  chip: string;
  cpu_cores: number;
  gpu_cores: number | null;
  total_memory_bytes: number;
  available_memory_bytes: number;
  unified_memory: boolean;
  gpus: Array<{ name: string; memory_total_bytes: number; memory_free_bytes: number }>;
  accelerator: 'metal' | 'cuda' | 'cpu' | string;
  model_capacity_bytes: number;
  capacity_source: string;
  bandwidth_gbps: number;
  bandwidth_source: 'table' | 'estimate' | string;
  backends: string[];
};

export type SpeedSample = { model: string; format: string; size_bytes: number; median_tokens_per_second: number; samples: number };

export type Backend = 'llama.cpp' | 'mlx';

/** The attention layout and size facts a memory and speed estimate needs. */
export type ModelStructure = {
  source: 'gguf' | 'config';
  architecture: string;
  layers: number;
  /** Sum over full-attention layers of kv_heads x (key_dim + value_dim): KV elements per token. */
  kvElementsFull: number;
  /** The same over sliding-window layers, which hold at most `slidingWindow` tokens. */
  kvElementsSwa: number;
  slidingWindow: number | null;
  contextMax: number | null;
  expertCount: number | null;
  expertUsed: number | null;
  /** Fraction of the weights that are routed experts (MoE), when it can be worked out. */
  expertShare: number | null;
  totalParams: number | null;
  /** MLX quantization bits and group size, from config.json. */
  quantBits: number | null;
  quantGroupSize: number | null;
  /** Recurrent / convolution layers keep a fixed state instead of KV. */
  recurrent: boolean;
  /** Extra per-token cache of layers with a sparse-attention index (Qwen4), kept at 16 bits. */
  kvElementsIndex?: number;
  /** Parameters of Qwen4's n-gram table, which can stay on disk. */
  ngramParams?: number;
};

export type FitTier = 'good' | 'tight' | 'no' | 'unknown';

export type FitEstimate = {
  tier: FitTier;
  reason: string;
  backend: Backend;
  weightsBytes: number;
  overheadBytes: number;
  /** KV cache at the comparison context (8K, or the model's limit if smaller). */
  kvBytes: number;
  totalBytes: number;
  capacityBytes: number;
  /** The context the memory figures above are taken at. */
  referenceContext: number;
  /** Largest context that fits, capped at the model's limit; 0 when even 4K does not. */
  maxContext: number;
  contextLimit: number | null;
  /** Estimated decode tokens/s at a short (4K) and a long (32K) conversation. */
  speedShort: number | null;
  speedLong: number | null;
  calibrated: boolean;
  /** Quantization quality, 0-100 (100 = F16). */
  precision: number | null;
  precisionLabel: string;
};

export type FitCalibration = { eta: Record<Backend, number>; calibrated: Record<Backend, number> };

// ── Hugging Face fetches ─────────────────────────────────────────────────────────

const GGUF_TYPES = { U8: 0, I8: 1, U16: 2, I16: 3, U32: 4, I32: 5, F32: 6, BOOL: 7, STRING: 8, ARRAY: 9, U64: 10, I64: 11, F64: 12 } as const;

class OutOfData extends Error {}

/** Reads GGUF metadata from the first bytes of a file, stopping at the tokenizer keys. */
export function parseGgufMetadata(buffer: ArrayBuffer): Record<string, unknown> {
  const view = new DataView(buffer);
  const decoder = new TextDecoder();
  let offset = 0;
  const need = (n: number) => { if (offset + n > view.byteLength) throw new OutOfData(); };
  const u32 = () => { need(4); const v = view.getUint32(offset, true); offset += 4; return v; };
  const u64 = () => { need(8); const v = Number(view.getBigUint64(offset, true)); offset += 8; return v; };
  const str = () => { const len = u64(); need(len); const v = decoder.decode(new Uint8Array(buffer, offset, len)); offset += len; return v; };
  const scalar = (type: number): unknown => {
    switch (type) {
      case GGUF_TYPES.U8: need(1); return view.getUint8(offset++);
      case GGUF_TYPES.I8: need(1); return view.getInt8(offset++);
      case GGUF_TYPES.U16: { need(2); const v = view.getUint16(offset, true); offset += 2; return v; }
      case GGUF_TYPES.I16: { need(2); const v = view.getInt16(offset, true); offset += 2; return v; }
      case GGUF_TYPES.U32: return u32();
      case GGUF_TYPES.I32: { need(4); const v = view.getInt32(offset, true); offset += 4; return v; }
      case GGUF_TYPES.F32: { need(4); const v = view.getFloat32(offset, true); offset += 4; return v; }
      case GGUF_TYPES.BOOL: need(1); return view.getUint8(offset++) !== 0;
      case GGUF_TYPES.STRING: return str();
      case GGUF_TYPES.U64: return u64();
      case GGUF_TYPES.I64: { need(8); const v = Number(view.getBigInt64(offset, true)); offset += 8; return v; }
      case GGUF_TYPES.F64: { need(8); const v = view.getFloat64(offset, true); offset += 8; return v; }
      default: throw new Error(`Unknown GGUF value type ${type}`);
    }
  };
  if (u32() !== 0x46554747) throw new Error('Not a GGUF file');
  const version = u32();
  if (version < 2) throw new Error(`GGUF v${version} is not supported`);
  u64(); // tensor count
  const kvCount = u64();
  const out: Record<string, unknown> = {};
  for (let i = 0; i < kvCount; i++) {
    const key = str();
    if (key.startsWith('tokenizer.')) break; // everything needed comes before the vocabulary
    const type = u32();
    if (type === GGUF_TYPES.ARRAY) {
      const itemType = u32();
      const count = u64();
      const keep = count <= 4096;
      const items: unknown[] = [];
      for (let j = 0; j < count; j++) {
        const value = scalar(itemType);
        if (keep) items.push(value);
      }
      out[key] = keep ? items : { length: count };
    } else {
      out[key] = scalar(type);
    }
  }
  return out;
}

const STRUCTURE_CACHE_KEY = 'llmeter.modelStructure.v3';
const memoryCache = new Map<string, Promise<ModelStructure | null>>();

function readCache(): Record<string, ModelStructure> {
  try { return JSON.parse(localStorage.getItem(STRUCTURE_CACHE_KEY) ?? '{}'); } catch { return {}; }
}

function writeCache(key: string, value: ModelStructure) {
  try {
    const cache = readCache();
    cache[key] = value;
    const keys = Object.keys(cache);
    for (const old of keys.slice(0, Math.max(0, keys.length - 300))) delete cache[old];
    localStorage.setItem(STRUCTURE_CACHE_KEY, JSON.stringify(cache));
  } catch { /* storage full: keep the in-memory copy */ }
}

function cached(key: string, load: () => Promise<ModelStructure | null>): Promise<ModelStructure | null> {
  const stored = readCache()[key];
  if (stored) return Promise.resolve(stored);
  let pending = memoryCache.get(key);
  if (!pending) {
    pending = load().then(value => { if (value) writeCache(key, value); return value; }).catch(() => null);
    memoryCache.set(key, pending);
  }
  return pending;
}

/** The GGUF header's structure, read with growing Range requests (256 KB up to 16 MB). */
export function fetchGgufStructure(url: string, cacheKey: string, totalParams: number | null): Promise<ModelStructure | null> {
  return cached(`gguf:${cacheKey}`, async () => {
    for (let bytes = 256 * 1024; bytes <= 16 * 1024 * 1024; bytes *= 4) {
      const response = await fetch(url, { headers: { Range: `bytes=0-${bytes - 1}` } });
      if (!response.ok) return null;
      const buffer = await response.arrayBuffer();
      try {
        return structureFromGguf(parseGgufMetadata(buffer), totalParams);
      } catch (err) {
        if (!(err instanceof OutOfData) || buffer.byteLength < bytes) return null;
      }
    }
    return null;
  });
}

/** config.json's structure (MLX and Transformers repos). */
export function fetchConfigStructure(url: string, cacheKey: string, totalParams: number | null): Promise<ModelStructure | null> {
  return cached(`config:${cacheKey}`, async () => {
    const response = await fetch(url);
    if (!response.ok) return null;
    return structureFromConfig(await response.json() as Record<string, unknown>, totalParams);
  });
}

/** An imported model's structure, from its own files. `read` returns the first bytes of the GGUF, or config.json. */
export async function readLocalStructure(format: string, read: (maxBytes: number) => Promise<ArrayBuffer>): Promise<ModelStructure | null> {
  for (let bytes = 256 * 1024; bytes <= 16 * 1024 * 1024; bytes *= 4) {
    const buffer = await read(format === 'mlx' ? 16 * 1024 * 1024 : bytes);
    if (format === 'mlx') return structureFromConfig(JSON.parse(new TextDecoder().decode(buffer)) as Record<string, unknown>, null);
    try {
      return structureFromGguf(parseGgufMetadata(buffer), null);
    } catch (err) {
      if (!(err instanceof OutOfData) || buffer.byteLength < bytes) return null;
    }
  }
  return null;
}

// ── Structure ────────────────────────────────────────────────────────────────────

const num = (value: unknown): number | null => (typeof value === 'number' && Number.isFinite(value) ? value : null);

export function structureFromGguf(meta: Record<string, unknown>, totalParams: number | null): ModelStructure {
  const arch = String(meta['general.architecture'] ?? 'unknown');
  const get = (key: string) => meta[`${arch}.${key}`];
  const layers = num(get('block_count')) ?? 0;
  const heads = num(get('attention.head_count')) ?? (Array.isArray(get('attention.head_count')) ? Math.max(...(get('attention.head_count') as number[])) : 0);
  const embedding = num(get('embedding_length')) ?? 0;
  const headDim = heads > 0 ? embedding / heads : 0;
  const keyDim = num(get('attention.key_length')) ?? headDim;
  const valueDim = num(get('attention.value_length')) ?? headDim;
  const kvRaw = get('attention.head_count_kv');
  const perLayerKv: number[] = Array.isArray(kvRaw)
    ? (kvRaw as number[]).map(Number)
    : Array.from({ length: layers }, () => num(kvRaw) ?? heads);
  // Hybrid models: only every Nth layer is full attention, the rest keep a recurrent state.
  const interval = num(get('full_attention_interval'));
  const attentionLayer = (i: number) => (interval ? (i + 1) % interval === 0 : perLayerKv[i] > 0);
  const recurrent = Boolean(interval) || perLayerKv.some(v => v === 0) || Boolean(get('ssm.state_size')) || Boolean(get('shortconv.l_cache'));
  // Sliding-window layers: an explicit per-layer pattern, else the known Gemma layouts.
  const window = num(get('attention.sliding_window'));
  const patternRaw = get('attention.sliding_window_pattern');
  const isSwa = (i: number): boolean => {
    if (!window) return false;
    if (Array.isArray(patternRaw)) return Boolean(patternRaw[i]);
    const period = num(patternRaw) ?? (arch.startsWith('gemma3') || arch.startsWith('gemma4') ? 6 : arch === 'gemma2' ? 2 : null);
    return period ? (i + 1) % period !== 0 : false;
  };
  let kvFull = 0;
  let kvSwa = 0;
  for (let i = 0; i < layers; i++) {
    if (!attentionLayer(i)) continue;
    const kv = (perLayerKv[i] || num(kvRaw) || heads) * (keyDim + valueDim);
    if (isSwa(i)) kvSwa += kv; else kvFull += kv;
  }
  const expertCount = num(get('expert_count'));
  const expertUsed = num(get('expert_used_count'));
  const expertFf = num(get('expert_feed_forward_length'));
  const params = totalParams ?? num(meta['general.parameter_count']);
  let expertShare: number | null = null;
  if (expertCount && expertCount > 1) {
    const leading = num(get('leading_dense_block_count')) ?? 0;
    expertShare = expertFf && params
      ? Math.min(0.97, (3 * (layers - leading) * expertCount * embedding * expertFf) / params)
      : 0.9;
  }
  return {
    source: 'gguf', architecture: arch, layers, kvElementsFull: kvFull, kvElementsSwa: kvSwa, slidingWindow: window,
    contextMax: num(get('context_length')), expertCount, expertUsed, expertShare, totalParams: params,
    quantBits: null, quantGroupSize: null, recurrent,
  };
}

export function structureFromConfig(root: Record<string, unknown>, totalParams: number | null): ModelStructure {
  const text = (root.text_config && typeof root.text_config === 'object' ? { ...root, ...root.text_config as Record<string, unknown> } : root);
  const layers = num(text.num_hidden_layers) ?? num(text.n_layer) ?? num(text.num_layers) ?? 0;
  const heads = num(text.num_attention_heads) ?? num(text.n_head) ?? 0;
  const kvHeads = num(text.num_key_value_heads) ?? heads;
  const hidden = num(text.hidden_size) ?? num(text.d_model) ?? 0;
  const headDim = num(text.head_dim) ?? (heads ? hidden / heads : 0);
  const layerTypes = Array.isArray(text.layer_types) ? text.layer_types as string[] : null;
  const window = num(text.sliding_window);
  let kvFull = 0;
  let kvSwa = 0;
  let recurrent = false;
  for (let i = 0; i < layers; i++) {
    const kind = layerTypes?.[i] ?? 'full_attention';
    if (kind === 'linear_attention') recurrent = true;
    else if (kind.includes('sliding')) kvSwa += kvHeads * 2 * headDim;
    else if (kind.includes('attention')) kvFull += kvHeads * 2 * headDim;
    else recurrent = true; // conv, mamba: fixed-size state, like linear_attention
  }
  // Qwen4 also caches a key and a pooled key per token for its attention index.
  const indexDim = (num(text.indexer_head_dim) ?? 0) * (num(text.indexer_kv_heads) ?? 1) * 2;
  const indexedLayers = indexDim ? (layerTypes ?? []).filter(kind => kind === 'full_attention').length : 0;
  const quant = (root.quantization ?? root.quantization_config) as Record<string, unknown> | undefined;
  const expertCount = num(text.num_experts) ?? num(text.num_local_experts) ?? num(text.n_routed_experts);
  const expertUsed = num(text.num_experts_per_tok) ?? num(text.num_experts_per_token);
  const moeFf = num(text.moe_intermediate_size);
  const params = totalParams;
  let expertShare: number | null = null;
  if (expertCount && expertCount > 1) {
    expertShare = moeFf && params ? Math.min(0.97, (3 * layers * expertCount * hidden * moeFf) / params) : 0.9;
  }
  return {
    source: 'config', architecture: String(text.model_type ?? (Array.isArray(root.architectures) ? root.architectures[0] : 'unknown')),
    layers, kvElementsFull: kvFull, kvElementsSwa: window ? kvSwa : 0, slidingWindow: window,
    contextMax: num(text.max_position_embeddings), expertCount, expertUsed, expertShare, totalParams: params,
    quantBits: num(quant?.bits), quantGroupSize: num(quant?.group_size), recurrent,
    kvElementsIndex: indexDim * indexedLayers,
    ngramParams: (num(text.ngram_vocab_size_base) ?? 0) * (num(text.ple_embed_dim) ?? 0),
  };
}

// ── Estimates ────────────────────────────────────────────────────────────────────

const GIB = 1024 ** 3;
const DEFAULT_ETA: Record<string, number> = { 'llama.cpp:metal': 0.65, 'llama.cpp:cuda': 0.7, 'llama.cpp:cpu': 0.5, 'mlx:metal': 0.75 };
const MOE_NAME = /(\bA\d+(\.\d+)?B\b|moe|mixtral)/i;

export function defaultEta(backend: Backend, hardware: HardwareProfile) {
  return DEFAULT_ETA[`${backend}:${hardware.accelerator}`] ?? 0.5;
}

/** Bandwidth efficiency per backend: the median of what this machine's dense models reached. */
export function calibrate(hardware: HardwareProfile, samples: SpeedSample[]): FitCalibration {
  const result: FitCalibration = {
    eta: { 'llama.cpp': defaultEta('llama.cpp', hardware), mlx: defaultEta('mlx', hardware) },
    calibrated: { 'llama.cpp': 0, mlx: 0 },
  };
  const bandwidth = hardware.bandwidth_gbps * 1e9;
  for (const backend of ['llama.cpp', 'mlx'] as Backend[]) {
    const etas: number[] = [];
    let requests = 0;
    for (const sample of samples) {
      const sampleBackend: Backend = sample.format === 'mlx' ? 'mlx' : 'llama.cpp';
      if (sampleBackend !== backend || MOE_NAME.test(sample.model) || sample.size_bytes <= 0) continue;
      etas.push(sample.median_tokens_per_second / (bandwidth / sample.size_bytes));
      requests += sample.samples;
    }
    if (etas.length === 0 || requests < 3) continue;
    etas.sort((a, b) => a - b);
    const median = etas[Math.floor(etas.length / 2)];
    result.eta[backend] = Math.min(1, Math.max(0.2, median));
    result.calibrated[backend] = requests;
  }
  return result;
}

const PRECISION: Array<[RegExp, number, string]> = [
  [/\b(F32|F16|BF16|FP16)\b/i, 100, 'Full'],
  [/\bQ8_0\b|\bQ8\b/i, 98, 'Near-lossless'],
  [/\bQ6_K\b|\bQ6\b/i, 95, 'Very high'],
  [/\bQ5_K(_[SML])?\b|\bQ5_[01]\b|\bQ5\b/i, 91, 'High'],
  [/\bIQ4_(XS|NL)\b/i, 85, 'Good'],
  [/\bQ4_K(_[SML])?\b|\bQ4\b/i, 86, 'Good'],
  [/\bQ4_[01]\b|MXFP4/i, 80, 'Good'],
  [/\bQ3_K(_[SML])?\b|\bIQ3_\w+\b|\bQ3\b/i, 70, 'Reduced'],
  [/\bQ2_K\w*\b|\bIQ2_\w+\b|\bQ2\b/i, 52, 'Low'],
  [/\bIQ1_\w+\b|\bQ1\w*\b/i, 30, 'Very low'],
];

/** Quality of a quantization, 0-100, from its name (GGUF) or bits (MLX). */
export function quantPrecision(name: string, mlxBits?: number | null): { score: number | null; label: string } {
  if (mlxBits) {
    const score = mlxBits >= 16 ? 100 : mlxBits >= 8 ? 97 : mlxBits >= 6 ? 93 : mlxBits >= 5 ? 89 : mlxBits >= 4 ? (/dwq/i.test(name) ? 86 : 82) : mlxBits >= 3 ? 65 : 45;
    return { score, label: `${mlxBits}-bit` };
  }
  // Keep `_` (it is part of names like Q4_K_M) and split on the other separators.
  const normalized = name.replace(/[-.\s/]+/g, ' ').toUpperCase();
  for (const [pattern, score, label] of PRECISION) {
    const match = normalized.match(pattern);
    if (match) return { score, label: `${label} (${match[0].toUpperCase()})` };
  }
  return { score: null, label: 'Unknown quant' };
}

export function kvBytes(structure: ModelStructure | null, context: number, weightsBytes: number, kvBytesPerElement = 2): number {
  if (!structure || (structure.kvElementsFull === 0 && structure.kvElementsSwa === 0 && !structure.recurrent)) {
    // Unknown layout: ~0.12% of the weights per 1K tokens, the order of a GQA 7-8B model.
    return weightsBytes * 0.0012 * (context / 1024);
  }
  const swaTokens = structure.slidingWindow ? Math.min(context, structure.slidingWindow) : context;
  const recurrentState = structure.recurrent ? 50 * 1024 * 1024 : 0;
  return (structure.kvElementsFull * context + structure.kvElementsSwa * swaTokens) * kvBytesPerElement
    + (structure.kvElementsIndex ?? 0) * context * 2 + recurrentState;
}

export type FitInput = {
  backend: Backend;
  weightsBytes: number | null;
  extraBytes?: number; // mmproj
  structure: ModelStructure | null;
  quantName: string;
  hardware: HardwareProfile;
  calibration: FitCalibration;
};

const SHORT_CONTEXT = 4096;
const LONG_CONTEXT = 32768;
const REFERENCE_CONTEXT = 8192;

export function estimateFit(input: FitInput): FitEstimate {
  const { backend, structure, hardware, calibration } = input;
  const weights = input.weightsBytes ?? 0;
  const capacity = hardware.model_capacity_bytes;
  const precision = quantPrecision(input.quantName, backend === 'mlx' ? structure?.quantBits ?? null : null);
  const contextLimit = structure?.contextMax ?? null;
  const base: FitEstimate = {
    tier: 'unknown', reason: '', backend, weightsBytes: weights, overheadBytes: 0, kvBytes: 0, totalBytes: 0,
    capacityBytes: capacity, referenceContext: REFERENCE_CONTEXT, maxContext: 0, contextLimit, speedShort: null, speedLong: null,
    calibrated: calibration.calibrated[backend] > 0, precision: precision.score, precisionLabel: precision.label,
  };
  if (backend === 'mlx' && !hardware.backends.includes('mlx')) return { ...base, tier: 'no', reason: 'MLX runs only on Apple Silicon' };
  if (!input.weightsBytes) return { ...base, reason: 'File size unknown' };

  const overhead = (backend === 'mlx' ? Math.max(0.5 * GIB, 0.03 * weights) : Math.max(0.3 * GIB, 0.02 * weights)) + (input.extraBytes ?? 0);
  const memoryAt = (context: number) => weights + overhead + kvBytes(structure, context, weights);
  const limit = contextLimit ?? 131072;
  const referenceContext = Math.min(REFERENCE_CONTEXT, limit);
  const total = memoryAt(referenceContext);

  // Largest context that fits, by bisection (memory grows with context).
  let maxContext = 0;
  if (memoryAt(Math.min(SHORT_CONTEXT, limit)) <= capacity) {
    let lo = Math.min(SHORT_CONTEXT, limit);
    let hi = limit;
    if (memoryAt(hi) <= capacity) lo = hi;
    while (hi - lo > 256) {
      const mid = Math.floor((lo + hi) / 2);
      if (memoryAt(mid) <= capacity) lo = mid; else hi = mid;
    }
    maxContext = lo;
  }

  const expertShare = structure?.expertShare ?? 0;
  const activeRatio = structure?.expertCount && structure.expertUsed ? structure.expertUsed / structure.expertCount : 1;
  const activeWeights = weights * (1 - expertShare * (1 - activeRatio));
  const bandwidth = hardware.bandwidth_gbps * 1e9 * calibration.eta[backend];
  const speedAt = (context: number) => bandwidth / (activeWeights + kvBytes(structure, Math.min(context, Math.max(maxContext, SHORT_CONTEXT)), weights));
  const speedShort = speedAt(SHORT_CONTEXT);
  const speedLong = speedAt(Math.min(LONG_CONTEXT, limit));

  let tier: FitTier;
  let reason: string;
  if (weights + overhead > capacity) {
    tier = 'no';
    reason = `Needs ${(weights + overhead) / GIB > 0 ? ((weights + overhead) / GIB).toFixed(1) : '?'} GB before any context; ${(capacity / GIB).toFixed(1)} GB usable`;
  } else if (maxContext < Math.min(SHORT_CONTEXT, limit)) {
    tier = 'no';
    reason = 'Weights fit, but not even a 4K context';
  } else if (total > capacity * 0.85 || maxContext < referenceContext) {
    tier = 'tight';
    reason = maxContext < referenceContext ? `Only ${Math.round(maxContext / 1024)}K context fits` : 'Uses over 85% of usable memory';
  } else if (speedShort < 10) {
    tier = 'tight';
    reason = 'Fits, but under 10 tok/s';
  } else {
    tier = 'good';
    reason = 'Fits comfortably';
  }
  return { ...base, tier, reason, overheadBytes: overhead, kvBytes: total - weights - overhead, totalBytes: total, referenceContext, maxContext, speedShort, speedLong };
}

// ── Context at load ──────────────────────────────────────────────────────────────

/** Bytes per KV element of llama.cpp's cache types. */
const KV_TYPE_BYTES: Record<string, number> = { f16: 2, q8_0: 1.0625, q5_1: 0.75, q5_0: 0.6875, q4_1: 0.625, q4_0: 0.5625 };

type ContextLoadOptions = {
  cache_type_k: string | null; cache_type_v: string | null; kv_bits: number | null; cache_ram_mib: number | null; ple_on_ssd: boolean; prompt_batch_size: number | null;
};

/**
 * The largest context an imported model can hold in this machine's memory with these load
 * options, capped at the model's limit; 0 when the weights alone do not fit, null when the
 * model's layout is unknown. An estimate: other apps using the GPU are not counted.
 */
export function contextThatFits(structure: ModelStructure | null, format: string, weightsBytes: number, limit: number, hardware: HardwareProfile | null, options: ContextLoadOptions): number | null {
  if (!structure || !hardware || structure.kvElementsFull + structure.kvElementsSwa === 0) return null;
  const mlx = format === 'mlx';
  const batch = options.prompt_batch_size ?? 512; // llama.cpp only
  // Buffers while reading a prompt.
  const working = mlx ? 2.2 * GIB : (0.3 + 0.4 * (batch / 512)) * GIB + 0.02 * weightsBytes;
  // oMLX cannot compress the cache of models with an attention index.
  const quantized = mlx && options.kv_bits !== null && !structure.kvElementsIndex;
  const elementBytes = mlx
    ? (quantized ? (options.kv_bits! + 0.5) / 8 : 2)
    : ((KV_TYPE_BYTES[options.cache_type_k ?? 'f16'] ?? 2) + (KV_TYPE_BYTES[options.cache_type_v ?? 'f16'] ?? 2)) / 2;
  // oMLX keeps finished prompts on disk, plus this much in memory.
  const promptCache = mlx ? Math.max(0, options.cache_ram_mib ?? 0) * 1024 ** 2 : 0;
  const onDisk = mlx && options.ple_on_ssd ? (structure.ngramParams ?? 0) * ((structure.quantBits ?? 16) + (structure.quantBits ? 0.5 : 0)) / 8 : 0;
  const free = hardware.model_capacity_bytes - (weightsBytes - onDisk) - working - promptCache;
  if (free <= 0) return 0;
  const memoryAt = (context: number) => kvBytes(structure, context, weightsBytes, elementBytes);
  if (memoryAt(limit) <= free) return limit;
  let lo = 0;
  let hi = limit;
  while (hi - lo > 256) {
    const mid = Math.floor((lo + hi) / 2);
    if (memoryAt(mid) <= free) lo = mid; else hi = mid;
  }
  return Math.floor(lo / 1024) * 1024;
}

// ── Radar and ranking ────────────────────────────────────────────────────────────

const clamp01 = (value: number) => Math.min(1, Math.max(0, value));

export function normalizeSpeed(tokensPerSecond: number): number {
  if (tokensPerSecond <= 30) return clamp01(tokensPerSecond / 30) * 0.5;
  if (tokensPerSecond <= 100) return 0.5 + ((tokensPerSecond - 30) / 70) * 0.4;
  return Math.min(1, 0.9 + 0.1 * Math.log10(tokensPerSecond / 100));
}

export type RadarAxis = { label: string; value: number | null; detail: string };

export function formatContext(tokens: number) {
  if (tokens >= 1024 * 1024) return `${(tokens / 1024 / 1024).toFixed(1)}M`;
  return `${Math.round(tokens / 1024)}K`;
}

export function formatParams(params: number) {
  return params >= 1e9 ? `${(params / 1e9).toFixed(params >= 1e10 ? 0 : 1)}B` : `${Math.round(params / 1e6)}M`;
}

export function speedRange(fit: FitEstimate) {
  if (fit.speedShort === null || fit.speedLong === null) return '—';
  const hi = Math.round(Math.max(fit.speedShort, fit.speedLong));
  const lo = Math.round(Math.min(fit.speedShort, fit.speedLong));
  return lo === hi ? `~${hi} tok/s` : `~${lo}–${hi} tok/s`;
}

export function radarAxes(fit: FitEstimate, structure: ModelStructure | null): RadarAxis[] {
  const fits = fit.tier === 'good' || fit.tier === 'tight';
  const params = structure?.totalParams ?? null;
  const headroom = fit.capacityBytes > 0 ? 1 - fit.totalBytes / fit.capacityBytes : 0;
  return [
    { label: 'SPEED', value: fits && fit.speedShort !== null ? normalizeSpeed(fit.speedShort) : fits ? null : 0, detail: fits ? speedRange(fit) : 'Does not run' },
    { label: 'MEMORY', value: fits ? clamp01(headroom) : 0, detail: fit.totalBytes ? `${(fit.totalBytes / GIB).toFixed(1)} of ${(fit.capacityBytes / GIB).toFixed(1)} GB` : '—' },
    { label: 'CONTEXT', value: fits && fit.maxContext ? clamp01((Math.log2(fit.maxContext) - 12) / 6) : 0, detail: fit.maxContext ? `up to ${formatContext(fit.maxContext)}` : '—' },
    { label: 'ACCURACY', value: fit.precision !== null ? fit.precision / 100 : null, detail: fit.precision !== null ? fit.precisionLabel : 'Not rated' },
    { label: 'SCALE', value: params ? clamp01(Math.log10(params / 5e8) / Math.log10(800)) : null, detail: params ? `${formatParams(params)} params` : 'Not rated' },
  ];
}

/** Preference slider positions, fastest to smartest: the weight given to speed. */
export const PREFERENCES = [
  { label: 'Fastest', speedWeight: 1 },
  { label: 'Faster', speedWeight: 0.75 },
  { label: 'Balanced', speedWeight: 0.5 },
  { label: 'Smarter', speedWeight: 0.25 },
  { label: 'Smartest', speedWeight: 0 },
] as const;

/** The option to recommend: the best speed/accuracy blend among those that run comfortably, else tightly. */
export function recommend<T extends { fit: FitEstimate }>(options: T[], speedWeight: number): T | null {
  const score = (fit: FitEstimate) => speedWeight * (fit.speedShort !== null ? normalizeSpeed(fit.speedShort) : 0) + (1 - speedWeight) * ((fit.precision ?? 50) / 100);
  for (const tier of ['good', 'tight'] as FitTier[]) {
    const candidates = options.filter(option => option.fit.tier === tier);
    if (candidates.length > 0) return candidates.reduce((best, option) => (score(option.fit) > score(best.fit) ? option : best));
  }
  return null;
}

export const TIER_LABEL: Record<FitTier, string> = { good: 'Runs well', tight: 'Tight fit', no: "Won't run", unknown: 'Unknown' };
