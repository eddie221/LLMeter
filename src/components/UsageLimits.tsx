import { Button, Card, Group, Modal, NumberInput, Stack, Text } from '@mantine/core';
import { useEffect, useState } from 'react';

import { useAsyncData } from '../hooks/useAsyncData';
import { invoke } from '../lib/backend';
import { formatCompact, formatCost } from '../lib/format';
import type { LimitValues, ModelPriceRecord, UsageLimit, UserAccount } from '../types';
import { ErrorCard } from './common';

/** Ids the backend uses for the limits of every user and of requests without an API key. */
export const EVERY_USER = -1;
const ANONYMOUS_USER = 0;

export type LimitTarget = { scope: 'user' | 'key'; id: number; name: string };

export const findLimit = (limits: UsageLimit[] | null | undefined, scope: 'user' | 'key', id: number) => limits?.find((limit) => limit.scope === scope && limit.target_id === id);

const FIELDS: { key: keyof LimitValues; label: string; cost?: boolean }[] = [
  { key: 'cost_per_day', label: 'Cost per day (USD)', cost: true },
  { key: 'cost_per_month', label: 'Cost per month (USD)', cost: true },
  { key: 'tokens_per_day', label: 'Tokens per day' },
  { key: 'tokens_per_month', label: 'Tokens per month' },
  { key: 'requests_per_minute', label: 'Requests per minute' },
];

/** The limits that apply to one user or key, e.g. "12K / 100K tokens today". */
export function LimitSummary({ limit }: { limit?: UsageLimit }) {
  if (!limit || FIELDS.every(({ key }) => limit[key] === null)) return <Text size="sm" c="dimmed">No limit</Text>;
  const line = (used: number, max: number | null, format: (value: number) => string, unit: string, period: string) => {
    if (max === null) return null;
    // The limits for every user have no usage of their own.
    if (limit.target_id === EVERY_USER) return <Text size="sm">{format(max)}{unit} {period === 'today' ? 'a day' : 'a month'}</Text>;
    return <Text size="sm" c={used >= max ? 'red' : undefined}>{format(used)} / {format(max)}{unit} {period}{used >= max ? ' (used up)' : ''}</Text>;
  };
  return <>
    {line(limit.cost_today, limit.cost_per_day, formatCost, '', 'today')}
    {line(limit.cost_this_month, limit.cost_per_month, formatCost, '', 'this month')}
    {line(limit.tokens_today, limit.tokens_per_day, formatCompact, ' tokens', 'today')}
    {line(limit.tokens_this_month, limit.tokens_per_month, formatCompact, ' tokens', 'this month')}
    {limit.requests_per_minute !== null ? <Text size="sm">{limit.requests_per_minute} requests/min</Text> : null}
  </>;
}

const NO_LIMITS: LimitValues = { requests_per_minute: null, tokens_per_day: null, tokens_per_month: null, cost_per_day: null, cost_per_month: null };

function describe(target: LimitTarget | null) {
  if (target?.scope === 'key') return 'Covers requests with this API key. The user’s own limits apply too.';
  if (target?.id === EVERY_USER) return 'Each user gets these limits, admins too, with their own count over all their API keys and their chats in the app. Limits set for one user in Users & keys replace them.';
  if (target?.id === ANONYMOUS_USER) return 'All requests without an API key share these limits. Leave a field empty to use the limit for every user, or enter 0 for no limit.';
  return 'Covers all of this user’s API keys and their chats in the app. Leave a field empty to use the limit for every user in Settings, or enter 0 for no limit.';
}

export function UsageLimitModal({ target, limits, currentUser, onClose, onSaved }: {
  target: LimitTarget | null;
  limits?: UsageLimit[] | null;
  currentUser: UserAccount;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [draft, setDraft] = useState<LimitValues>(NO_LIMITS);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  useEffect(() => {
    setError(null);
    setDraft((target && findLimit(limits, target.scope, target.id)?.own) ?? NO_LIMITS);
    // Only when the dialog opens: a reload behind it must not discard what was typed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target]);
  const hasDefault = target?.scope === 'user' && target.id !== EVERY_USER;
  const everyone = hasDefault ? findLimit(limits, 'user', EVERY_USER) : undefined;

  const save = async () => {
    if (!target || saving) return;
    setError(null);
    setSaving(true);
    try {
      await invoke('set_usage_limit', { input: { scope: target.scope, target_id: target.id, ...draft }, requesterRole: currentUser.role });
      onSaved();
    } catch (err) { setError(String(err)); } finally { setSaving(false); }
  };

  return (
    <Modal opened={Boolean(target)} onClose={() => { if (!saving) onClose(); }} title={`Usage limits: ${target?.name ?? ''}`} centered>
      <form onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <Stack>
          {error ? <ErrorCard message={error} /> : null}
          <Text size="sm" c="dimmed">{describe(target)} Input and output both count. Requests over a limit are refused with HTTP 429.</Text>
          {FIELDS.map(({ key, label, cost }) => {
            const inherited = everyone?.[key] ?? null;
            return (
              <NumberInput
                key={key}
                label={label}
                placeholder={inherited === null ? 'No limit' : `Every user: ${cost ? formatCost(inherited) : inherited.toLocaleString()}`}
                min={hasDefault || cost ? 0 : 1}
                allowDecimal={Boolean(cost)}
                allowNegative={false}
                prefix={cost ? '$' : undefined}
                thousandSeparator=","
                value={draft[key] ?? ''}
                onChange={(value) => setDraft((d) => ({ ...d, [key]: value === '' ? null : Number(value) }))}
              />
            );
          })}
          <Text size="sm" c="dimmed">Cost uses the prices in Model pricing. A model without a price does not count toward a cost limit.</Text>
          <Group justify="end">
            <Button variant="default" disabled={saving} onClick={onClose}>Cancel</Button>
            <Button type="submit" loading={saving}>Save</Button>
          </Group>
        </Stack>
      </form>
    </Modal>
  );
}

const SETTINGS_TARGETS: (LimitTarget & { description: string })[] = [
  { scope: 'user', id: EVERY_USER, name: 'Every user', description: 'The limit each user gets. Give one user a different limit in Users & keys.' },
  { scope: 'user', id: ANONYMOUS_USER, name: 'Anonymous requests', description: 'Shared by all requests without an API key; they get the limit for every user unless you set one here. While “Require API key” is off, every API request counts as anonymous, even one that sends a key.' },
];

/** The limits for every user and for anonymous requests, in Settings. */
export function UsageLimitsCard({ currentUser }: { currentUser: UserAccount }) {
  const limits = useAsyncData<UsageLimit[]>(() => invoke('list_usage_limits', { requesterRole: currentUser.role }), [currentUser.role]);
  const prices = useAsyncData<ModelPriceRecord[]>(() => invoke('list_model_prices', { requesterRole: currentUser.role }), [currentUser.role]);
  const [target, setTarget] = useState<LimitTarget | null>(null);
  const costLimited = limits.data?.some((limit) => limit.cost_per_day !== null || limit.cost_per_month !== null);
  const unpriced = (prices.data ?? []).filter((price) => price.imported && price.input_per_million === null).map((price) => price.model);

  return (
    <Card withBorder className="appSettingsCard">
      <Stack gap="md">
        <div>
          <Text component="h2" className="lbl cardTitle">Usage limits</Text>
          <Text c="dimmed" size="sm">Limit how much may be used each day and each month, by cost or by tokens. Days start at midnight on this computer.</Text>
        </div>
        {limits.error || prices.error ? <ErrorCard message={limits.error ?? prices.error ?? ''} /> : null}
        {costLimited && unpriced.length ? (
          <Card withBorder className="noticeCard info">
            <Text size="sm">These models have no price, so a cost limit does not stop their use: {unpriced.join(', ')}. Set prices in Model pricing, or add a token limit.</Text>
          </Card>
        ) : null}
        {SETTINGS_TARGETS.map((item) => (
          <Group key={item.id} justify="space-between" wrap="nowrap" align="start">
            <div className="grow">
              <Text fw={800} size="sm">{item.name}</Text>
              <Text c="dimmed" size="xs">{item.description}</Text>
            </div>
            <div style={{ flexShrink: 0 }}>{limits.data ? <LimitSummary limit={findLimit(limits.data, item.scope, item.id)} /> : null}</div>
            <Button variant="default" size="xs" disabled={!limits.data} onClick={() => setTarget(item)} aria-label={`Set limits: ${item.name}`} style={{ flexShrink: 0 }}>Set limits</Button>
          </Group>
        ))}
      </Stack>
      <UsageLimitModal target={target} limits={limits.data} currentUser={currentUser} onClose={() => setTarget(null)} onSaved={() => { setTarget(null); void limits.reload(); }} />
    </Card>
  );
}
