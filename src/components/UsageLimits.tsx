import { Button, Group, Modal, NumberInput, Stack, Text } from '@mantine/core';
import { useEffect, useState } from 'react';

import { invoke } from '../lib/backend';
import { formatCompact } from '../lib/format';
import type { UsageLimit, UserAccount } from '../types';
import { ErrorCard } from './common';

export type LimitTarget = { scope: 'user' | 'key'; id: number; name: string };

/** The limits of one user or key in a table cell, e.g. "12K / 100K today". */
export function LimitSummary({ limit }: { limit?: UsageLimit }) {
  if (!limit) return <Text size="sm" c="dimmed">No limit</Text>;
  const line = (used: number, max: number | null, period: string) => max === null ? null
    : <Text size="sm" c={used >= max ? 'red' : undefined}>{formatCompact(used)} / {formatCompact(max)} {period}{used >= max ? ' (used up)' : ''}</Text>;
  return <>
    {line(limit.tokens_today, limit.tokens_per_day, 'today')}
    {line(limit.tokens_this_month, limit.tokens_per_month, 'this month')}
    {limit.requests_per_minute !== null ? <Text size="sm">{limit.requests_per_minute} requests/min</Text> : null}
  </>;
}

type Draft = Pick<UsageLimit, 'requests_per_minute' | 'tokens_per_day' | 'tokens_per_month'>;
const FIELDS: { key: keyof Draft; label: string }[] = [
  { key: 'tokens_per_day', label: 'Tokens per day' },
  { key: 'tokens_per_month', label: 'Tokens per month' },
  { key: 'requests_per_minute', label: 'Requests per minute' },
];

export function UsageLimitModal({ target, limit, currentUser, onClose, onSaved }: {
  target: LimitTarget | null;
  limit?: UsageLimit;
  currentUser: UserAccount;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [draft, setDraft] = useState<Draft>({ requests_per_minute: null, tokens_per_day: null, tokens_per_month: null });
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  useEffect(() => {
    setError(null);
    setDraft({ requests_per_minute: limit?.requests_per_minute ?? null, tokens_per_day: limit?.tokens_per_day ?? null, tokens_per_month: limit?.tokens_per_month ?? null });
    // Only when the dialog opens: a reload behind it must not discard what was typed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target]);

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
          <Text size="sm" c="dimmed">
            {target?.scope === 'user' ? 'Covers all of this user’s API keys and their chats in the app.' : 'Covers requests with this API key. The user’s own limits apply too.'} Input and output tokens both count. Requests over a limit are refused with HTTP 429.
          </Text>
          {FIELDS.map(({ key, label }) => (
            <NumberInput key={key} label={label} placeholder="No limit" min={1} allowDecimal={false} allowNegative={false} thousandSeparator="," value={draft[key] ?? ''} onChange={(value) => setDraft((d) => ({ ...d, [key]: value === '' ? null : Number(value) }))} />
          ))}
          <Text size="sm" c="dimmed">When Settings allows requests without an API key, those requests have no limits.</Text>
          <Group justify="end">
            <Button variant="default" disabled={saving} onClick={onClose}>Cancel</Button>
            <Button type="submit" loading={saving}>Save</Button>
          </Group>
        </Stack>
      </form>
    </Modal>
  );
}
