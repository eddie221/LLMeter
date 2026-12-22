import { Checkbox, NumberInput, Select, Text } from '@mantine/core';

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

/** llama.cpp speed-ups for one model: prompt-cache reuse and TTL, KV cache quantization,
 *  flash attention and speculative decoding (cache options first). Shared by the wide and compact load panels. */
export function AccelerationFields({
  settings,
  onChange,
  disabled,
  isMlx,
  draftCandidates,
  size,
}: {
  settings: ModelLoadSettings;
  onChange: (settings: ModelLoadSettings) => void;
  disabled: boolean;
  isMlx: boolean;
  draftCandidates: ModelRecord[];
  size?: 'xs';
}) {
  if (isMlx) {
    return <Text size="xs" c="dimmed">These options apply to GGUF models run by llama.cpp. mlx-lm manages its own prompt cache.</Text>;
  }
  const set = (patch: Partial<ModelLoadSettings>) => onChange({ ...settings, ...patch });
  const quantizedV = Boolean(settings.cache_type_v && settings.cache_type_v !== 'f16');
  const reuseOn = settings.cache_reuse !== null && settings.cache_reuse > 0;
  return (
    <>
      <NumberInput
        size={size}
        label="KV cache lifetime (min)"
        description="Clear the model's KV cache after this many idle minutes. Leave empty to keep it until the model is ejected."
        min={1}
        allowDecimal={false}
        value={settings.cache_ttl_secs !== null ? Math.max(1, Math.round(settings.cache_ttl_secs / 60)) : ''}
        onChange={(v) => set({ cache_ttl_secs: v !== '' && Number(v) > 0 ? Number(v) * 60 : null })}
        disabled={disabled}
      />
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
        <NumberInput size={size} label="Min reuse chunk (tokens)" min={1} max={8192} allowDecimal={false} value={settings.cache_reuse ?? 256} onChange={(v) => set({ cache_reuse: Number(v) || 256 })} disabled={disabled} />
      ) : null}
      <NumberInput
        size={size}
        label="Prompt cache RAM (MiB)"
        description="llama.cpp also keeps recent prompts in system RAM (--cache-ram). Empty = llama.cpp default, 0 = off."
        min={-1}
        allowDecimal={false}
        value={settings.cache_ram_mib ?? ''}
        onChange={(v) => set({ cache_ram_mib: v === '' ? null : Number(v) })}
        disabled={disabled}
      />
      <Select size={size} label="KV cache type K" description="Quantize the K cache to fit a longer context (--cache-type-k)." data={kvTypes} value={settings.cache_type_k ?? 'f16'} onChange={(v) => set({ cache_type_k: v === 'f16' || !v ? null : v })} disabled={disabled} />
      <Select size={size} label="KV cache type V" description="Quantized V needs flash attention (--cache-type-v)." data={kvTypes} value={settings.cache_type_v ?? 'f16'} onChange={(v) => set({ cache_type_v: v === 'f16' || !v ? null : v })} disabled={disabled} />
      <Select
        size={size}
        label="Flash Attention"
        description="Faster attention with less memory, also on Apple Metal (--flash-attn)."
        data={[{ value: 'auto', label: 'Auto (llama.cpp decides)' }, { value: 'on', label: 'On' }, { value: 'off', label: 'Off' }]}
        value={settings.flash_attention ?? 'auto'}
        onChange={(v) => set({ flash_attention: v === 'auto' || !v ? null : v })}
        error={quantizedV && settings.flash_attention === 'off' ? 'A quantized V cache needs flash attention.' : undefined}
        disabled={disabled}
      />
      <Select
        size={size}
        label="Draft model (speculative decoding)"
        description="A smaller model of the same family drafts tokens and this model verifies them (--model-draft). Usually 1.5 to 2.5x faster."
        placeholder="None"
        clearable
        searchable
        data={draftCandidates.map(m => ({ value: String(m.id), label: m.name }))}
        value={settings.draft_model_id !== null ? String(settings.draft_model_id) : null}
        onChange={(v) => set({ draft_model_id: v ? Number(v) : null, draft_max: v ? (settings.draft_max ?? 16) : null })}
        disabled={disabled}
        nothingFoundMessage="No other GGUF models imported"
      />
      {settings.draft_model_id !== null ? (
        <NumberInput size={size} label="Max draft tokens" description="Tokens the draft model proposes per step." min={1} max={64} allowDecimal={false} value={settings.draft_max ?? 16} onChange={(v) => set({ draft_max: Number(v) || 16 })} disabled={disabled} />
      ) : null}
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

/** Load options remembered per model: acceleration plus reasoning effort. */
const accelerationKeys = ['flash_attention', 'cache_reuse', 'cache_type_k', 'cache_type_v', 'draft_model_id', 'draft_max', 'cache_ttl_secs', 'cache_ram_mib', 'reasoning_effort'] as const;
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
      if (key in saved) (base as Record<string, unknown>)[key] = saved[key] ?? null;
    }
  } catch {
    // Ignore unreadable storage; fall back to defaults.
  }
  return base;
}

export function rememberAcceleration(modelId: number, settings: ModelLoadSettings) {
  try {
    localStorage.setItem(storageKey(modelId), JSON.stringify(Object.fromEntries(accelerationKeys.map(k => [k, settings[k]]))));
  } catch {
    // Storage may be unavailable; remembering is best-effort.
  }
}
