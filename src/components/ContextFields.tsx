import { Button, Checkbox, Group, NumberInput, Slider, Text } from '@mantine/core';
import { useEffect, useState } from 'react';

import { invoke, isWeb } from '../lib/backend';
import { contextThatFits, readLocalStructure, type HardwareProfile, type ModelStructure } from '../lib/modelFit';
import type { ModelLoadSettings, ModelRecord } from '../types';

const MIN_CONTEXT = 512;
const FALLBACK_MAX = 131072;
const DEFAULT_COMPACT = 80;

export type ContextLimits = {
  /** The model's own limit. */
  max: number;
  maxKnown: boolean;
  /** What fits in memory here; null while unknown. */
  fits: number | null;
  /** The length used until the user picks one. */
  initial: number;
};

/** How long a context the model allows and how much of it fits in this computer's memory. */
export function useContextLimits(model: ModelRecord | null, settings: ModelLoadSettings, hardware: HardwareProfile | null): ContextLimits {
  const [structures, setStructures] = useState<Record<number, ModelStructure | null>>({});
  const id = model?.id ?? null;
  const known = id !== null && id in structures;
  useEffect(() => {
    if (!model || isWeb || known) return;
    let cancelled = false;
    readLocalStructure(model.format, (maxBytes) => invoke<ArrayBuffer>('read_model_header', { modelId: model.id, maxBytes }))
      .catch(() => null)
      .then(structure => { if (!cancelled) setStructures(current => ({ ...current, [model.id]: structure })); });
    return () => { cancelled = true; };
  }, [id, known]); // eslint-disable-line react-hooks/exhaustive-deps

  const structure = id !== null ? structures[id] ?? null : null;
  const limit = model?.context_length_max ?? structure?.contextMax ?? null;
  const max = limit ?? FALLBACK_MAX;
  const fits = model ? contextThatFits(structure, model.format, model.size_bytes, max, hardware, settings) : null;
  // MLX used the model's full limit before, which can be far more than the memory holds.
  const initial = model?.format === 'mlx' ? (fits && fits >= MIN_CONTEXT ? fits : max) : Math.min(4096, max);
  return { max, maxKnown: limit !== null, fits, initial };
}

export const clampContext = (value: number, max: number) => Math.min(max, Math.max(Math.min(MIN_CONTEXT, max), Math.round(value)));

const tokens = (n: number) => n.toLocaleString();

/** Context length with the model's limit and this computer's limit marked, and when to compact. */
export function ContextFields({ limits, value, onChange, settings, onSettings, isMlx, disabled, size }: {
  limits: ContextLimits;
  /** The chosen length, or null while the default applies. */
  value: number | null;
  onChange: (value: number) => void;
  settings: ModelLoadSettings;
  onSettings: (settings: ModelLoadSettings) => void;
  isMlx: boolean;
  disabled: boolean;
  size?: 'xs';
}) {
  const [draft, setDraft] = useState<number | string | null>(null);
  const { max, fits } = limits;
  const length = clampContext(value ?? limits.initial, max);
  const percent = settings.compact_percent;
  const tooLong = fits !== null && length > fits;
  const commit = () => {
    if (draft !== null && draft !== '' && Number(draft) > 0) onChange(clampContext(Number(draft), max));
    setDraft(null);
  };
  return (
    <>
      <NumberInput
        size={size}
        label="Context Length"
        description={isMlx ? 'Longest conversation in tokens. mlx-lm has no limit of its own, so LLMeter refuses longer prompts instead of running out of memory.' : 'Token window size (--ctx-size).'}
        min={MIN_CONTEXT}
        max={max}
        step={512}
        allowDecimal={false}
        clampBehavior="none"
        value={draft ?? length}
        onChange={setDraft}
        onBlur={commit}
        onKeyDown={(e) => { if (e.key === 'Enter') commit(); }}
        disabled={disabled}
      />
      <Slider
        size={size}
        thumbLabel="Context length"
        min={Math.min(MIN_CONTEXT, max)}
        max={max}
        step={512}
        value={length}
        onChange={(v) => { setDraft(null); onChange(clampContext(v, max)); }}
        color={tooLong ? 'red' : undefined}
        disabled={disabled}
        marks={fits !== null && fits >= MIN_CONTEXT && fits < max ? [{ value: fits }] : undefined}
      />
      <div className="contextLimits">
        <Text size="xs" c="dimmed">Fits on this computer: <Text span c={tooLong ? 'red' : 'teal'} fw={700}>{fits === null ? 'unknown' : fits >= max ? 'the full length' : `about ${tokens(fits)}`}</Text></Text>
        <Text size="xs" c="dimmed">Model limit: <Text span fw={700}>{limits.maxKnown ? tokens(max) : 'unknown'}</Text></Text>
      </div>
      {tooLong ? (
        <Group gap="xs" justify="space-between" wrap="nowrap">
          <Text size="xs" c="red">{fits >= MIN_CONTEXT ? 'Longer than what fits. The model may run out of memory.' : 'The model itself hardly fits in memory.'}</Text>
          {fits >= MIN_CONTEXT ? <Button size="compact-xs" variant="default" style={{ flexShrink: 0 }} onClick={() => { setDraft(null); onChange(fits); }} disabled={disabled}>Use {tokens(fits)}</Button> : null}
        </Group>
      ) : null}
      <Checkbox
        size={size}
        labelPosition="right"
        label="Compact long conversations"
        description="When a conversation nears the context length, the model summarizes the older messages and continues from the summary. That request takes longer, and details can be lost."
        checked={percent !== null}
        onChange={(e) => onSettings({ ...settings, compact_percent: e.currentTarget.checked ? DEFAULT_COMPACT : null })}
        disabled={disabled}
      />
      {percent !== null ? (
        <div>
          <Text size="xs" c="dimmed" mb={4}>Compact at <Text span fw={700} c="teal">{percent}%</Text> of the context, about {tokens(Math.round(length * percent / 100))} tokens</Text>
          <Slider size={size} thumbLabel="Compact at percent of context" min={30} max={90} step={5} value={percent} label={(v) => `${v}%`} onChange={(v) => onSettings({ ...settings, compact_percent: v })} disabled={disabled} />
        </div>
      ) : null}
    </>
  );
}

const storageKey = (modelId: number) => `llmeter.context.${modelId}`;

/** The context length last chosen for this model, or null. */
export function savedContext(modelId: number): number | null {
  try { return Number(localStorage.getItem(storageKey(modelId))) || null; } catch { return null; }
}

export function rememberContext(modelId: number, value: number | null) {
  try { value === null ? localStorage.removeItem(storageKey(modelId)) : localStorage.setItem(storageKey(modelId), String(value)); } catch { /* storage unavailable */ }
}
