import { Checkbox, Divider, NumberInput, Select, Text } from '@mantine/core';

import { allReasoningOptions } from '../lib/reasoning';
import type { ModelLoadSettings, ModelRecord, ReasoningEffort } from '../types';

const kvTypes = [
  { value: 'f16', label: 'f16 (default, full precision)' },
  { value: 'q8_0', label: 'q8_0 (about half the memory)' },
  { value: 'q5_1', label: 'q5_1' },
  { value: 'q5_0', label: 'q5_0' },
  { value: 'q4_1', label: 'q4_1' },
  { value: 'q4_0', label: 'q4_0 (smallest, lowest quality)' },
];

const mlxKvBits = [
  { value: 'off', label: 'Off (full precision)' },
  { value: '8', label: '8-bit (about half the memory)' },
  { value: '6', label: '6-bit' },
  { value: '4', label: '4-bit (about a quarter)' },
  { value: '3', label: '3-bit' },
  { value: '2', label: '2-bit (smallest, lowest quality)' },
];

const loadModes = [
  { value: 'auto', label: 'Auto (llama.cpp decides)' },
  { value: 'mmap', label: 'Memory-map (the system can reclaim it)' },
  { value: 'none', label: 'Read into RAM (no memory-map)' },
  { value: 'mlock', label: 'Lock in RAM (never swapped)' },
];

type FieldsProps = {
  settings: ModelLoadSettings;
  onChange: (settings: ModelLoadSettings) => void;
  disabled: boolean;
  size?: 'xs';
};

/** Number field where empty means the engine's default (null). */
function OptionalNumber({ value, onChange, ...props }: {
  label: string;
  description: string;
  placeholder?: string;
  min: number;
  max?: number;
  value: number | null;
  onChange: (value: number | null) => void;
  disabled: boolean;
  size?: 'xs';
}) {
  return <NumberInput {...props} allowDecimal={false} value={value ?? ''} onChange={(v) => onChange(v === '' || !Number.isFinite(Number(v)) ? null : Number(v))} />;
}

/** Load options that save memory or add speed. GGUF (llama.cpp) and MLX (oMLX) support
 *  different ones, so only those of the model's engine show. Shared by the wide and compact load panels. */
export function AccelerationFields({ isMlx, draftCandidates, ...props }: FieldsProps & {
  isMlx: boolean;
  draftCandidates: ModelRecord[];
}) {
  return isMlx ? <MlxMemoryFields {...props} /> : <LlamaFields {...props} draftCandidates={draftCandidates} />;
}

/** How many requests the engine batches together (continuous batching). */
function ParallelField({ settings, onChange, ...common }: FieldsProps) {
  return <OptionalNumber {...common} label="Parallel requests" description="Requests answered at the same time, batched together. More requests finish sooner in total, each one runs slower and needs its own cache. Others wait in the queue." placeholder="Same as in Settings" min={1} max={16} value={settings.parallel} onChange={(v) => onChange({ ...settings, parallel: v })} />;
}

function MlxMemoryFields({ settings, onChange, disabled, size }: FieldsProps) {
  const set = (patch: Partial<ModelLoadSettings>) => onChange({ ...settings, ...patch });
  const common = { size, disabled };
  return (
    <>
      <Divider label="Save memory" labelPosition="left" />
      <Select
        {...common}
        label="KV cache quantization"
        description="Compress the conversation cache (TurboQuant). Saves most in long chats; fewer bits can lower quality. Parts of the cache oMLX cannot compress stay as they are."
        data={mlxKvBits}
        value={settings.kv_bits === null ? 'off' : String(settings.kv_bits)}
        onChange={(v) => set({ kv_bits: !v || v === 'off' ? null : Number(v) })}
        allowDeselect={false}
      />
      <Checkbox
        size={size}
        labelPosition="right"
        label="Keep Qwen4 n-gram table on SSD"
        description="Frees the memory of Qwen4's largest table (about 11.5 GB for 35B-A3B at 4-bit) and reads it from disk, which slows replies. Other models ignore it."
        checked={settings.ple_on_ssd}
        onChange={(e) => set({ ple_on_ssd: e.currentTarget.checked })}
        disabled={disabled}
      />
      <OptionalNumber {...common} label="Prompt cache in memory (MiB)" description="Finished prompts are kept on disk. Keeping recent ones in memory as well resumes chats faster but uses this much more." placeholder="Off" min={0} value={settings.cache_ram_mib} onChange={(v) => set({ cache_ram_mib: v })} />
      <OptionalNumber {...common} label="Prompt cache on disk (GB)" description="Lets a chat continue without reading it again, even after the model was reloaded. It holds conversation data in LLMeter's data folder and is removed with the model." placeholder="Default (20)" min={1} max={1000} value={settings.ssd_cache_gb} onChange={(v) => set({ ssd_cache_gb: v })} />
      <Divider label="Speed" labelPosition="left" />
      <ParallelField {...common} settings={settings} onChange={onChange} />
    </>
  );
}

function LlamaFields({ settings, onChange, disabled, size, draftCandidates }: FieldsProps & { draftCandidates: ModelRecord[] }) {
  const set = (patch: Partial<ModelLoadSettings>) => onChange({ ...settings, ...patch });
  const common = { size, disabled };
  const quantizedV = Boolean(settings.cache_type_v && settings.cache_type_v !== 'f16');
  const reuseOn = settings.cache_reuse !== null && settings.cache_reuse > 0;
  const lazyBlocked = settings.load_mode !== null && settings.load_mode !== 'mmap';
  return (
    <>
      <Divider label="Save memory" labelPosition="left" />
      <Select {...common} label="KV cache type K" description="Compress the K cache (--cache-type-k). Saves most with a long context." data={kvTypes} value={settings.cache_type_k ?? 'f16'} onChange={(v) => set({ cache_type_k: v === 'f16' || !v ? null : v })} />
      <Select {...common} label="KV cache type V" description="Compress the V cache (--cache-type-v). Needs flash attention." data={kvTypes} value={settings.cache_type_v ?? 'f16'} onChange={(v) => set({ cache_type_v: v === 'f16' || !v ? null : v })} />
      <OptionalNumber {...common} label="Prompt cache RAM (MiB)" description="llama.cpp also keeps recent prompts in system RAM (--cache-ram). 0 = off, -1 = no limit." placeholder="llama.cpp default" min={-1} value={settings.cache_ram_mib} onChange={(v) => set({ cache_ram_mib: v })} />
      <OptionalNumber {...common} label="Context checkpoints" description="Saved states per request slot for sliding-window and hybrid models (--ctx-checkpoints). Fewer saves RAM, but editing an earlier message may re-read the whole chat." placeholder="llama.cpp default" min={0} max={256} value={settings.ctx_checkpoints} onChange={(v) => set({ ctx_checkpoints: v })} />
      <OptionalNumber {...common} label="Prompt batch size" description="Prompt tokens processed at once (--ubatch-size). Smaller needs less working memory but reads prompts more slowly. An embedding input must fit in one batch." placeholder="llama.cpp default" min={32} max={8192} value={settings.prompt_batch_size} onChange={(v) => set({ prompt_batch_size: v })} />
      <OptionalNumber
        {...common}
        label="Sleep when idle (min)"
        description="Free the model's memory after this many idle minutes but keep it listed (--sleep-idle-seconds). The next request loads it again, so it starts more slowly."
        placeholder="Never"
        min={1}
        value={settings.sleep_idle_secs !== null ? Math.max(1, Math.round(settings.sleep_idle_secs / 60)) : null}
        onChange={(v) => set({ sleep_idle_secs: v ? v * 60 : null })}
      />
      <OptionalNumber
        {...common}
        label="KV cache lifetime (min)"
        description="Clear the model's KV cache after this many idle minutes. Leave empty to keep it until the model is ejected."
        min={1}
        value={settings.cache_ttl_secs !== null ? Math.max(1, Math.round(settings.cache_ttl_secs / 60)) : null}
        onChange={(v) => set({ cache_ttl_secs: v ? v * 60 : null })}
      />
      <Select {...common} label="Weight loading" description="How the model file is read (--load-mode)." data={loadModes} value={settings.load_mode ?? 'auto'} onChange={(v) => set({ load_mode: !v || v === 'auto' ? null : v, ...(v === 'none' || v === 'mlock' ? { lazy_tensors: false } : {}) })} allowDeselect={false} />
      <Checkbox
        size={size}
        labelPosition="right"
        label="Read embeddings from disk"
        description={lazyBlocked ? 'Needs Weight loading set to Auto or Memory-map.' : 'Read per-layer embeddings only when needed (--lazy-mode). Helps models that have them, such as Gemma E2B and E4B.'}
        checked={settings.lazy_tensors}
        onChange={(e) => set({ lazy_tensors: e.currentTarget.checked })}
        disabled={disabled || lazyBlocked}
      />
      <Divider label="Speed" labelPosition="left" />
      <ParallelField {...common} settings={settings} onChange={onChange} />
      <Checkbox
        size={size}
        labelPosition="right"
        label="Reuse cached prompt prefix"
        description="Skip recomputing a shared prefix such as the system prompt or earlier turns (--cache-reuse)."
        checked={reuseOn}
        onChange={(e) => set({ cache_reuse: e.currentTarget.checked ? 256 : null })}
        disabled={disabled}
      />
      {reuseOn ? (
        <NumberInput {...common} label="Min reuse chunk (tokens)" min={1} max={8192} allowDecimal={false} value={settings.cache_reuse ?? 256} onChange={(v) => set({ cache_reuse: Number(v) || 256 })} />
      ) : null}
      <Select
        {...common}
        label="Flash Attention"
        description="Faster attention with less memory, also on Apple Metal (--flash-attn)."
        data={[{ value: 'auto', label: 'Auto (llama.cpp decides)' }, { value: 'on', label: 'On' }, { value: 'off', label: 'Off' }]}
        value={settings.flash_attention ?? 'auto'}
        onChange={(v) => set({ flash_attention: v === 'auto' || !v ? null : v })}
        error={quantizedV && settings.flash_attention === 'off' ? 'A quantized V cache needs flash attention.' : undefined}
      />
      <Select
        {...common}
        label="Draft model (speculative decoding)"
        description="A smaller model of the same family drafts tokens and this model verifies them (--model-draft). Usually 1.5 to 2.5x faster, but uses extra memory."
        placeholder="None"
        clearable
        searchable
        data={draftCandidates.map(m => ({ value: String(m.id), label: m.name }))}
        value={settings.draft_model_id !== null ? String(settings.draft_model_id) : null}
        onChange={(v) => set({ draft_model_id: v ? Number(v) : null, draft_max: v ? (settings.draft_max ?? 16) : null })}
        nothingFoundMessage="No other GGUF models imported"
      />
      {settings.draft_model_id !== null ? (
        <>
          <NumberInput {...common} label="Max draft tokens" description="Tokens the draft model proposes per step." min={1} max={64} allowDecimal={false} value={settings.draft_max ?? 16} onChange={(v) => set({ draft_max: Number(v) || 16 })} />
          <Select {...common} label="Draft KV cache type" description="Compress the draft model's KV cache (--cache-type-k-draft, --cache-type-v-draft)." data={kvTypes} value={settings.draft_cache_type ?? 'f16'} onChange={(v) => set({ draft_cache_type: v === 'f16' || !v ? null : v })} />
        </>
      ) : null}
      <Divider label="GPU and system RAM" labelPosition="left" />
      <Text size="xs" c="dimmed">These move memory from a graphics card to system RAM. On Apple Silicon both are the same memory, so they save nothing there.</Text>
      <OptionalNumber {...common} label="GPU layers" description="Model layers kept on the GPU (--n-gpu-layers). 0 = CPU only." placeholder="As many as fit" min={0} max={999} value={settings.n_gpu_layers} onChange={(v) => set({ n_gpu_layers: v })} />
      <OptionalNumber {...common} label="MoE layers in system RAM" description="Keep the experts of the first N layers in system RAM (--n-cpu-moe). Only for mixture-of-experts models." placeholder="None" min={0} max={999} value={settings.n_cpu_moe} onChange={(v) => set({ n_cpu_moe: v })} />
      <Checkbox size={size} labelPosition="right" label="KV cache in system RAM" description="Keep the KV cache off the GPU (--no-kv-offload). Slower." checked={settings.kv_on_cpu} onChange={(e) => set({ kv_on_cpu: e.currentTarget.checked })} disabled={disabled} />
    </>
  );
}

/** Default reasoning effort for a thinking model (GGUF or MLX). */
export function ReasoningEffortField({ settings, onChange, disabled, size }: {
  settings: ModelLoadSettings;
  onChange: (settings: ModelLoadSettings) => void;
  disabled: boolean;
  size?: 'xs';
}) {
  return (
    <Select
      size={size}
      label="Reasoning effort"
      description="How much a thinking model thinks when a request does not say. A level the model lacks becomes its nearest one; other models ignore this."
      data={[{ value: 'default', label: 'Model default' }, ...allReasoningOptions]}
      value={settings.reasoning_effort ?? 'default'}
      onChange={(v) => onChange({ ...settings, reasoning_effort: !v || v === 'default' ? null : v as ReasoningEffort })}
      allowDeselect={false}
      disabled={disabled}
    />
  );
}

/** Load options remembered per model: memory, acceleration and reasoning effort. */
const accelerationKeys = ['flash_attention', 'cache_reuse', 'cache_type_k', 'cache_type_v', 'draft_model_id', 'draft_max', 'cache_ttl_secs', 'cache_ram_mib', 'reasoning_effort',
  'kv_bits', 'ssd_cache_gb', 'ple_on_ssd', 'prompt_batch_size', 'load_mode', 'lazy_tensors', 'ctx_checkpoints', 'sleep_idle_secs', 'draft_cache_type', 'n_gpu_layers', 'n_cpu_moe', 'kv_on_cpu', 'compact_percent', 'parallel'] as const;
type Acceleration = Pick<ModelLoadSettings, typeof accelerationKeys[number]>;
const storageKey = (modelId: number) => `llmeter.acceleration.${modelId}`;

/** The acceleration options last used to load this model, or the defaults. */
export function savedAcceleration(modelId: number, defaults: ModelLoadSettings): Acceleration {
  const base = Object.fromEntries(accelerationKeys.map(k => [k, defaults[k]])) as Acceleration;
  try {
    const raw = localStorage.getItem(storageKey(modelId));
    if (!raw) return base;
    const saved = JSON.parse(raw) as Partial<Acceleration>;
    for (const key of accelerationKeys) {
      // Null is from when compacting was off unless chosen, so it is not a choice; off is saved as 0.
      if (key === 'compact_percent' && saved[key] === null) continue;
      if (key in saved) (base as Record<string, unknown>)[key] = saved[key] ?? null;
    }
    base.compact_percent ||= null;
  } catch {
    // Ignore unreadable storage; fall back to defaults.
  }
  return base;
}

export function rememberAcceleration(modelId: number, settings: ModelLoadSettings) {
  try {
    localStorage.setItem(storageKey(modelId), JSON.stringify(Object.fromEntries(accelerationKeys.map(k => [k, k === 'compact_percent' ? settings[k] ?? 0 : settings[k]]))));
  } catch {
    // Storage may be unavailable; remembering is best-effort.
  }
}
