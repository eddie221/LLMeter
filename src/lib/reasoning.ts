import type { LoadedModelStatus, ReasoningEffort, ReasoningInfo } from '../types';

export const REASONING_LABELS: Record<ReasoningEffort, string> = {
  none: 'Off',
  minimal: 'Minimal',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  xhigh: 'Extra high',
  max: 'Max',
};

export type ReasoningOption = { value: ReasoningEffort; label: string };

/** Every level, for settings made before the model is loaded and its own levels are known. */
export const allReasoningOptions = (Object.keys(REASONING_LABELS) as ReasoningEffort[]).map(value => ({ value, label: REASONING_LABELS[value] }));

/** The efforts a model offers in Chat; empty when it has no reasoning setting. */
export function reasoningOptions(status: LoadedModelStatus | undefined): ReasoningOption[] {
  const option = (value: ReasoningEffort) => ({ value, label: REASONING_LABELS[value] });
  const support = status?.reasoning;
  if (!support) return [];
  const off = support.toggle ? [option('none')] : [];
  // A model without levels only thinks or does not; any level turns it on.
  if (support.levels.length === 0) return [...off, { value: 'medium', label: 'On' }];
  return [...off, ...support.levels.map(option)];
}

/** One line such as "Off, Low, High (default High)" for a model's details. */
export function thinkingSummary(reasoning: ReasoningInfo | null): string {
  if (!reasoning) return 'Unknown';
  if (!reasoning.supported) return 'No';
  const hasLevels = reasoning.levels.length > 0;
  const choices = [...(reasoning.can_disable ? ['Off'] : []), ...(hasLevels ? reasoning.levels.map(level => REASONING_LABELS[level]) : ['On'])].join(', ');
  const whenOn = hasLevels ? reasoning.default_effort && REASONING_LABELS[reasoning.default_effort] : reasoning.default_enabled && 'On';
  const standard = reasoning.default_enabled === false ? 'Off' : whenOn;
  return standard ? `${choices} (default ${standard})` : choices;
}
