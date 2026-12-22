import { Badge, Button, Card, Group, Modal, NumberInput, Stack, Table, Text } from '@mantine/core';
import { useCallback, useState } from 'react';

import type { ModelPriceRecord, UserAccount } from '../types';
import { ErrorCard, Header, NoMatches, StatusToast, TableControls } from '../components/common';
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
  const table = useTableState(prices.data, (row) => row.model, {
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
  const complete = typeof input === 'number' && typeof output === 'number';

  return (
    <Stack>
      <Header title="Model pricing" subtitle="US dollars per million tokens. The Cost view on the Dashboard uses these prices for all usage, past and future." onRefresh={() => void prices.reload()} />
      {prices.error ? <ErrorCard message={prices.error} /> : null}
      <Card withBorder>
        <Group justify="space-between" align="end">
          <Text component="h2" className="lbl cardTitle">Prices per 1M tokens</Text>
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
                <Table.Td data-label=""><Button size="xs" variant="default" onClick={() => openEdit(row)} aria-label={`${isPriced(row) ? 'Edit' : 'Set'} price of ${row.model}`}>{isPriced(row) ? 'Edit' : 'Set price'}</Button></Table.Td>
              </Table.Tr>
            ))}</Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        {prices.data && prices.data.length === 0 ? <Text size="sm" c="dimmed" ta="center" py="md">No models yet. Import one on the Server &amp; models page.</Text> : null}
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
      {toast ? <StatusToast message={toast} onClose={closeToast} /> : null}
    </Stack>
  );
}
