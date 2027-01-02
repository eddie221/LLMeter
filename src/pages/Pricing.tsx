import { Badge, Button, Card, Group, Modal, NumberInput, Stack, Table, Text } from '@mantine/core';
import { useCallback, useState } from 'react';

import type { ModelPriceRecord, UserAccount } from '../types';
import { ErrorCard, Header, NoMatches, Segmented, StatusToast, TableControls } from '../components/common';
import { useAsyncData } from '../hooks/useAsyncData';
import { PHONE_WIDTH, useIsCompact } from '../hooks/useIsCompact';
import { useTableState } from '../hooks/useTableState';
import { invoke } from '../lib/backend';
import { formatCompact } from '../lib/format';

const isPriced = (row: ModelPriceRecord) => row.input_per_million !== null && row.output_per_million !== null;
const priceText = (value: number | null) => (value === null ? '—' : `$${value.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 6 })}`);

/** Admin page: what each model costs per million input and output tokens. */
export function PricingPage({ currentUser }: { currentUser: UserAccount }) {
  const isPhone = useIsCompact(PHONE_WIDTH);
  const prices = useAsyncData<ModelPriceRecord[]>(() => invoke('list_model_prices', { requesterRole: currentUser.role }), [currentUser.role]);
  const [editing, setEditing] = useState<ModelPriceRecord | null>(null);
  const [input, setInput] = useState<number | string>('');
  const [output, setOutput] = useState<number | string>('');
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const closeToast = useCallback(() => setToast(null), []);
  const [view, setView] = useState<'visible' | 'hidden'>('visible');
  const [toDelete, setToDelete] = useState<ModelPriceRecord | null>(null);
  const hiddenCount = prices.data?.filter((row) => row.hidden).length ?? 0;
  const shown = prices.data?.filter((row) => row.hidden === (view === 'hidden'));
  const table = useTableState(shown, (row) => row.model, {
    filters: [
      { key: 'price', label: 'Price', value: (row) => (isPriced(row) ? 'set' : 'unpriced'), options: [{ value: 'set', label: 'Set' }, { value: 'unpriced', label: 'Unpriced' }] },
      { key: 'source', label: 'Model', value: (row) => (row.imported ? 'imported' : 'other'), options: [{ value: 'imported', label: 'Imported' }, { value: 'other', label: 'Not imported' }], allLabel: 'All models' },
    ],
  });

  const openEdit = (row: ModelPriceRecord) => {
    setInput(row.input_per_million ?? '');
    setOutput(row.output_per_million ?? '');
    setError(null);
    setEditing(row);
  };
  const save = async (inputPrice: number | null, outputPrice: number | null) => {
    if (!editing || saving) return;
    setSaving(true);
    setError(null);
    try {
      await invoke('set_model_price', {
        input: { model: editing.model, input_per_million: inputPrice, output_per_million: outputPrice },
        requesterRole: currentUser.role,
      });
      setToast(inputPrice === null ? `Deleted the price of ${editing.model}.` : `Saved the price of ${editing.model}.`);
      setEditing(null);
      await prices.reload();
    } catch (err) { setError(String(err)); } finally { setSaving(false); }
  };
  const hide = async (row: ModelPriceRecord) => {
    try {
      await invoke('hide_model_price', { model: row.model, hidden: !row.hidden, requesterRole: currentUser.role });
      setToast(row.hidden ? `${row.model} is visible again.` : `Hid ${row.model}. Find it under Hidden.`);
      await prices.reload();
    } catch (err) { setToast(String(err)); }
  };
  const remove = async () => {
    if (!toDelete || saving) return;
    setSaving(true);
    setError(null);
    try {
      await invoke('delete_model_price', { model: toDelete.model, requesterRole: currentUser.role });
      setToast(`Deleted ${toDelete.model} from Model pricing.`);
      setToDelete(null);
      await prices.reload();
    } catch (err) { setError(String(err)); } finally { setSaving(false); }
  };
  const complete = typeof input === 'number' && typeof output === 'number';

  return (
    <Stack>
      <Header title="Model pricing" subtitle="US dollars per million tokens. The Cost view on the Dashboard uses these prices for all usage, past and future." onRefresh={() => void prices.reload()} />
      {prices.error ? <ErrorCard message={prices.error} /> : null}
      <Card withBorder>
        <Group justify="space-between" align="end">
          <Group gap="md">
            <Text component="h2" className="lbl cardTitle">Prices per 1M tokens</Text>
            <Segmented label="Visible or hidden models" value={view} onSelect={setView} options={[{ value: 'visible', label: 'Visible' }, { value: 'hidden', label: `Hidden (${hiddenCount})` }]} />
          </Group>
          <TableControls {...table.controls} searchPlaceholder="Model name…" />
        </Group>
        <Table.ScrollContainer minWidth={isPhone ? 0 : 820}>
          <Table mt="md" className="stackTable" highlightOnHover>
            <Table.Thead><Table.Tr><Table.Th>Model</Table.Th><Table.Th>Input price</Table.Th><Table.Th>Output price</Table.Th><Table.Th>Requests</Table.Th><Table.Th>Input tokens</Table.Th><Table.Th>Output tokens</Table.Th><Table.Th>Actions</Table.Th></Table.Tr></Table.Thead>
            <Table.Tbody>{table.rows.map((row) => (
              <Table.Tr key={row.model}>
                <Table.Td data-label="Model"><Group gap={8}><Text span size="sm">{row.model}</Text>{row.imported ? null : <Badge color="gray" variant="light" title="Used before, but not in the model list now">Not imported</Badge>}</Group></Table.Td>
                {isPriced(row) ? <>
                  <Table.Td data-label="Input price"><span className="num">{priceText(row.input_per_million)}</span></Table.Td>
                  <Table.Td data-label="Output price"><span className="num">{priceText(row.output_per_million)}</span></Table.Td>
                </> : <>
                  <Table.Td data-label="Input price"><Badge color="amber" variant="outline">Unpriced</Badge></Table.Td>
                  <Table.Td data-label="Output price"><Badge color="amber" variant="outline">Unpriced</Badge></Table.Td>
                </>}
                <Table.Td data-label="Requests"><span className="num">{row.requests.toLocaleString()}</span></Table.Td>
                <Table.Td data-label="Input tokens"><span className="num">{formatCompact(row.input_tokens)}</span></Table.Td>
                <Table.Td data-label="Output tokens"><span className="num">{formatCompact(row.output_tokens)}</span></Table.Td>
                <Table.Td data-label=""><Group gap={6}>
                  <Button size="xs" variant="default" onClick={() => openEdit(row)} aria-label={`${isPriced(row) ? 'Edit' : 'Set'} price of ${row.model}`}>{isPriced(row) ? 'Edit' : 'Set price'}</Button>
                  <Button size="xs" variant="default" onClick={() => void hide(row)} aria-label={`${row.hidden ? 'Unhide' : 'Hide'} ${row.model}`}>{row.hidden ? 'Unhide' : 'Hide'}</Button>
                  <Button size="xs" color="red" variant="light" disabled={row.imported} title={row.imported ? 'Still in the model list. Delete the model on the Server & models page first, or hide it here.' : undefined} onClick={() => { setError(null); setToDelete(row); }} aria-label={`Delete ${row.model}`}>Delete</Button>
                </Group></Table.Td>
              </Table.Tr>
            ))}</Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        {prices.data && prices.data.length === 0 ? <Text size="sm" c="dimmed" ta="center" py="md">No models yet. Import one on the Server &amp; models page.</Text> : null}
        {prices.data?.length && shown?.length === 0 ? <Text size="sm" c="dimmed" ta="center" py="md">{view === 'hidden' ? 'No hidden models.' : 'All models are hidden. Choose Hidden to see them.'}</Text> : null}
        {table.noMatches ? <NoMatches search={table.search} filtered={table.filtersActive} /> : null}
      </Card>
      <Modal opened={Boolean(editing)} onClose={() => { if (!saving) setEditing(null); }} title="Model price" centered>
        <form onSubmit={(event) => { event.preventDefault(); if (complete) void save(input, output); }}>
          <Stack>
            {error ? <ErrorCard message={error} /> : null}
            <Text fw={600} style={{ overflowWrap: 'anywhere' }}>{editing?.model}</Text>
            <NumberInput label="Input, per 1M tokens" required data-autofocus prefix="$" min={0} decimalScale={6} allowNegative={false} value={input} onChange={setInput} />
            <NumberInput label="Output, per 1M tokens" description="Thinking tokens count as output." required prefix="$" min={0} decimalScale={6} allowNegative={false} value={output} onChange={setOutput} />
            <Text size="sm" c="dimmed">Enter 0 for a free model. A new price also applies to usage already logged.</Text>
            <Group justify="space-between">
              {editing && isPriced(editing) ? <Button color="red" variant="light" disabled={saving} onClick={() => void save(null, null)}>Remove price</Button> : <span />}
              <Group>
                <Button variant="default" disabled={saving} onClick={() => setEditing(null)}>Cancel</Button>
                <Button type="submit" loading={saving} disabled={!complete}>Save</Button>
              </Group>
            </Group>
          </Stack>
        </form>
      </Modal>
      <Modal opened={Boolean(toDelete)} onClose={() => { if (!saving) setToDelete(null); }} title="Delete from Model pricing" centered transitionProps={{ exitDuration: 0 }}>
        {toDelete ? (
          <Stack gap="sm">
            {error ? <ErrorCard message={error} /> : null}
            <Text size="sm" style={{ overflowWrap: 'anywhere' }}>Delete <b>{toDelete.model}</b>{isPriced(toDelete) ? ` and its price (${priceText(toDelete.input_per_million)} input, ${priceText(toDelete.output_per_million)} output)` : ''} from this page?</Text>
            <Text size="sm">Its usage records stay ({toDelete.requests.toLocaleString()} requests, {formatCompact(toDelete.input_tokens + toDelete.output_tokens)} tokens).{' '}
              {isPriced(toDelete)
                ? 'Without a price, past usage no longer counts toward costs on the Dashboard or cost limits, so those totals go down. The Dashboard lists it as usage without a price.'
                : 'Costs do not change, because it has no price.'}</Text>
            <Text size="sm" c="dimmed">The model comes back to this page if it is imported or used again. To keep the price, hide the model instead.</Text>
            <Group justify="flex-end">
              <Button variant="default" disabled={saving} onClick={() => setToDelete(null)} data-autofocus>Cancel</Button>
              <Button color="red" variant="light" loading={saving} onClick={() => void remove()}>Delete</Button>
            </Group>
          </Stack>
        ) : null}
      </Modal>
      {toast ? <StatusToast message={toast} onClose={closeToast} /> : null}
    </Stack>
  );
}
