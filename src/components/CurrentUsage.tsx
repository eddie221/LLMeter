import { Card, Group, Progress, SimpleGrid, Table, Text } from '@mantine/core';

import { PHONE_WIDTH, useIsCompact } from '../hooks/useIsCompact';
import { useTableState } from '../hooks/useTableState';
import { formatCompact, formatCost } from '../lib/format';
import type { UserUsage } from '../types';
import { ErrorCard, NoMatches, TableControls } from './common';

const userName = (row: UserUsage) => row.display_name || row.username || 'Anonymous requests';
const pairs = (row: UserUsage): [number, number | null][] => [
  [row.tokens_today, row.tokens_per_day], [row.tokens_this_month, row.tokens_per_month],
  [row.cost_today, row.cost_per_day], [row.cost_this_month, row.cost_per_month],
];

function limitState(row: UserUsage) {
  const limited = pairs(row).filter((pair): pair is [number, number] => pair[1] !== null);
  if (!limited.length) return 'none';
  return limited.some(([used, max]) => used >= max) ? 'reached' : 'within';
}

/** One amount, with a bar and what is left when it has a limit. */
function Amount({ used, max, format, label }: { used: number; max: number | null; format: (value: number) => string; label: string }) {
  if (max === null) return <Text size="sm">{format(used)}</Text>;
  const reached = used >= max;
  return (
    <div>
      <Text size="sm" c={reached ? 'red' : undefined}>{format(used)} / {format(max)}</Text>
      <Progress size="sm" my={4} value={Math.min(100, (used / max) * 100)} color={reached ? 'red' : undefined} aria-label={label} />
      <Text size="xs" c="dimmed">{reached ? 'Limit reached' : `${format(max - used)} left`}</Text>
    </div>
  );
}

const COLUMNS = [
  { label: 'Tokens today', cell: (row: UserUsage) => <Amount used={row.tokens_today} max={row.tokens_per_day} format={formatCompact} label="Tokens today" /> },
  { label: 'Tokens this month', cell: (row: UserUsage) => <Amount used={row.tokens_this_month} max={row.tokens_per_month} format={formatCompact} label="Tokens this month" /> },
  { label: 'Cost today', cell: (row: UserUsage) => <Amount used={row.cost_today} max={row.cost_per_day} format={formatCost} label="Cost today" /> },
  { label: 'Cost this month', cell: (row: UserUsage) => <Amount used={row.cost_this_month} max={row.cost_per_month} format={formatCost} label="Cost this month" /> },
];

/** Usage today and this month against the limits: a table of users, or the numbers of one. */
export function CurrentUsageCard({ usage, error, table }: { usage?: UserUsage[] | null; error: string | null; table: boolean }) {
  const isPhone = useIsCompact(PHONE_WIDTH);
  const users = useTableState(usage, (row) => `${userName(row)} ${row.username ?? ''}`, {
    defaultShown: '10',
    filters: [
      { key: 'user', label: 'User', value: userName, allLabel: 'All users' },
      { key: 'limit', label: 'Limit', value: limitState, options: [{ value: 'none', label: 'No limit' }, { value: 'within', label: 'Within limit' }, { value: 'reached', label: 'Limit reached' }] },
    ],
  });
  const unpriced = (usage ?? []).reduce((sum, row) => sum + row.unpriced_tokens_this_month, 0);
  const one = usage?.[0];

  return (
    <Card withBorder>
      <Group justify="space-between" align="end">
        <div>
          <Text component="h2" className="lbl cardTitle">Current usage</Text>
          <Text size="sm" c="dimmed">Today and this month, whatever time range is chosen above. Days start at midnight on the LLMeter computer.</Text>
        </div>
        {table ? <TableControls {...users.controls} searchPlaceholder="User name…" /> : null}
      </Group>
      {error ? <ErrorCard message={error} /> : null}
      {table ? <>
        <Table.ScrollContainer minWidth={isPhone ? 0 : 760}>
          <Table mt="md" className="stackTable">
            <Table.Thead><Table.Tr><Table.Th>User</Table.Th>{COLUMNS.map(({ label }) => <Table.Th key={label}>{label}</Table.Th>)}</Table.Tr></Table.Thead>
            <Table.Tbody>{users.rows.map((row) => (
              <Table.Tr key={row.target_id}>
                <Table.Td data-label="User">{userName(row)}</Table.Td>
                {COLUMNS.map(({ label, cell }) => <Table.Td key={label} data-label={label}>{cell(row)}</Table.Td>)}
              </Table.Tr>
            ))}</Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        {users.noMatches ? <NoMatches search={users.search} filtered={users.filtersActive} /> : null}
      </> : one ? (
        <SimpleGrid cols={{ base: 1, xs: 2, md: 4 }} mt="md">
          {COLUMNS.map(({ label, cell }) => <div key={label}><Text size="sm" c="dimmed">{label}</Text>{cell(one)}</div>)}
        </SimpleGrid>
      ) : null}
      {unpriced > 0 ? <Text size="sm" c="dimmed" mt="sm">Costs leave out {formatCompact(unpriced)} tokens this month from models without a price.</Text> : null}
    </Card>
  );
}
