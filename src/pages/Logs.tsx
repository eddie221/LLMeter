import { invoke } from '../lib/backend';
import {
  Badge,
  Button,
  Card,
  Checkbox,
  Menu,
  Group,
  Modal,
  SimpleGrid,
  Stack,
  Table,
  Text,
  Textarea,
  TextInput,
} from '@mantine/core';
import { useDebouncedValue } from '@mantine/hooks';
import React, { useState } from 'react';

import type { LogPage, RequestLogRecord, UserAccount } from '../types';
import { EmptyState, ErrorCard, Header, NoMatches, TableControls } from '../components/common';
import { useAsyncData } from '../hooks/useAsyncData';
import { PHONE_WIDTH, useIsCompact } from '../hooks/useIsCompact';
import { formatDate } from '../lib/format';

const LOG_MODULE_PALETTE = ['#ffb547', '#5cc8e0', '#c49bff', '#7fd88f', '#ff8a6b', '#f2e05c', '#6f9cff', '#ff7ab8', '#b6e36a', '#4fd1b0'];

function PromptBlock({ label, text }: { label: string; text: string }) {
  const [expanded, setExpanded] = useState(false);
  return (
    <div className="promptBlock">
      <Group justify="space-between" align="center" mb={4}>
        <Text size="sm" fw={500}>{label}</Text>
        <Button size="compact-xs" variant="default" onClick={() => setExpanded(value => !value)}>{expanded ? 'Collapse' : 'Expand'}</Button>
      </Group>
      <Textarea className={expanded ? 'promptText' : 'promptText collapsed'} autosize minRows={expanded ? 5 : 3} maxRows={expanded ? undefined : 5} value={text} readOnly />
    </div>
  );
}

export function hashModuleColor(module: string): string {
  let h = 0;
  for (let i = 0; i < module.length; i++) h = (h * 31 + module.charCodeAt(i)) >>> 0;
  return LOG_MODULE_PALETTE[h % LOG_MODULE_PALETTE.length];
}

export function logLineColor(line: string): string {
  // Outbound request marker  →  blue
  if (line.startsWith('$ ') || line.startsWith('> ')) return '#7dd3fc';
  // Successful response       →  green
  if (line.startsWith('< 2')) return '#6ee7b7';
  // Error response / keyword  →  red
  if (line.startsWith('< 4') || line.startsWith('< 5')) return '#f87171';
  if (/\berror\b/i.test(line)) return '#f87171';
  // Warning keyword           →  yellow
  if (/\bwarn\b/i.test(line)) return '#fbbf24';
  // Model ready / success states  →  green (info)
  if (/\bready\b|\bejected\b|\bloaded\b/i.test(line)) return '#6ee7b7';
  // In-progress / debug states    →  blue (debug)
  if (/\bgenerating\b|\bdebug\b/i.test(line)) return '#7dd3fc';
  return '#9ca3af';
}

export function renderLogLine(line: string): React.ReactNode {
  const match = line.match(/^(\[[^\]]+\])\s*([\s\S]*)$/);
  if (!match) return <span style={{ color: logLineColor(line) }}>{line}</span>;
  const [, tag, rest] = match;
  const module = tag.slice(1, -1);
  return (
    <>
      <span style={{ color: hashModuleColor(module), fontWeight: 700 }}>{tag}</span>
      {rest ? <span style={{ color: logLineColor(rest) }}>{' '}{rest}</span> : null}
    </>
  );
}

export function LogsPage({ currentUser }: { currentUser: UserAccount }) {
  const isPhone = useIsCompact(PHONE_WIDTH);
  const [search, setSearch] = useState('');
  const [selected, setSelected] = useState<RequestLogRecord | null>(null);
  const [visibleColumns, setVisibleColumns] = useState<string[]>(['time', 'userId', 'username', 'endpoint', 'model', 'key', 'tokens', 'cached', 'speed', 'status', 'details']);
  const [debouncedSearch] = useDebouncedValue(search, 300);
  const [picked, setPicked] = useState<Record<string, string | null>>({});
  const [shown, setShown] = useState('25');
  const [page, setPage] = useState(0);
  const size = Number(shown);
  const offset = page * size;
  const requester = { requesterUserId: currentUser.id, requesterRole: currentUser.role };
  // Search, filters and paging run on the server. Each load brings two pages, so Next shows at once.
  const { data, error, reload } = useAsyncData<LogPage & { offset: number }>(
    async () => ({ ...await invoke<LogPage>('log_page', { filter: { ...picked, search: debouncedSearch, offset, limit: size * 2 }, ...requester }), offset }),
    [debouncedSearch, picked, offset, size, currentUser.id, currentUser.role],
  );
  const detail = useAsyncData<RequestLogRecord>(() => invoke('get_log', { id: selected?.id, ...requester }), [selected?.id], selected !== null);
  const detailText = detail.data?.id === selected?.id ? detail.data : null;
  // Until a page that was not loaded ahead arrives (Previous), the rows shown so far stay.
  const start = data && offset === data.offset + size ? size : 0;
  const visibleLogs = data?.logs.slice(start, start + size) ?? [];
  const filtersActive = Object.values(picked).some(value => value != null);
  const filter = (key: string, label: string, allLabel: string, options: { value: string; label: string }[]) => ({ key, label, allLabel, options, value: picked[key] ?? null });
  const choices = (values?: string[]) => (values ?? []).map(value => ({ value, label: value }));
  const controls = {
    shown,
    onShownChange: (value: string) => { setShown(value); setPage(0); },
    page,
    totalPages: Math.max(1, Math.ceil((data?.matched ?? 0) / size)),
    onPageChange: setPage,
    filters: [
      filter('user', 'User', 'All users', choices(data?.users)),
      filter('model', 'Model', 'All models', choices(data?.models)),
      filter('endpoint', 'Endpoint', 'All endpoints', choices(data?.endpoints)),
      filter('status', 'Status', 'All', [{ value: 'ok', label: 'OK' }, { value: 'error', label: 'Errors' }]),
    ],
    onFilterChange: (key: string, value: string | null) => { setPicked(current => ({ ...current, [key]: value })); setPage(0); },
    onClearFilters: filtersActive ? () => { setPicked({}); setPage(0); } : undefined,
    total: data?.total ?? 0,
    matched: data?.matched ?? 0,
  };
  const hasColumn = (key: string) => visibleColumns.includes(key);
  const logColumnOptions = [
    { value: 'time', label: 'Time' },
    { value: 'userId', label: 'True name' },
    { value: 'username', label: 'Username' },
    { value: 'endpoint', label: 'Endpoint' },
    { value: 'model', label: 'Model' },
    { value: 'key', label: 'Key' },
    { value: 'tokens', label: 'Tokens' },
    { value: 'cached', label: 'Cached' },
    { value: 'speed', label: 'Tokens/s' },
    { value: 'status', label: 'Status' },
    { value: 'details', label: 'Details' },
  ];

  return <Stack>
    <Header title="Logs" subtitle="Search prompts, outputs, token counts, and API key prefixes." onRefresh={reload} />
    {error ? <ErrorCard message={error} /> : null}
    <Group align="end">
      <TextInput label="Search" placeholder="Prompt, output, model or key prefix" leftSection={<i className="bi bi-search" aria-hidden="true" />} value={search} onChange={(e) => { setSearch(e.currentTarget.value); setPage(0); }} className="grow" />
      <Menu closeOnItemClick={false} position="bottom-end" withinPortal>
        <Menu.Target>
          <Button variant="default" leftSection={<i className="bi bi-layout-three-columns" aria-hidden="true" />}>Columns {visibleColumns.length < logColumnOptions.length ? `(${visibleColumns.length}/${logColumnOptions.length})` : ''}</Button>
        </Menu.Target>
        <Menu.Dropdown>
          <Menu.Label>Show columns</Menu.Label>
          {logColumnOptions.map(option => (
            <Menu.Item key={option.value} onClick={() => setVisibleColumns((cols) => cols.includes(option.value) ? cols.filter(c => c !== option.value) : [...cols, option.value])} leftSection={<Checkbox size="xs" checked={hasColumn(option.value)} readOnly tabIndex={-1} aria-hidden="true" />}>
              {option.label}
            </Menu.Item>
          ))}
        </Menu.Dropdown>
      </Menu>
    </Group>
    <Group justify="end">
      <TableControls {...controls} />
    </Group>
    <Card withBorder>
      <Table.ScrollContainer minWidth={isPhone ? 0 : 1120} type="native" className="logTableScroll">
        <Table highlightOnHover className="centeredLogTable stackTable">
          <Table.Thead><Table.Tr>
            {hasColumn('time') ? <Table.Th>Time</Table.Th> : null}
            {hasColumn('userId') ? <Table.Th>True name</Table.Th> : null}
            {hasColumn('username') ? <Table.Th>Username</Table.Th> : null}
            {hasColumn('endpoint') ? <Table.Th>Endpoint</Table.Th> : null}
            {hasColumn('model') ? <Table.Th>Model</Table.Th> : null}
            {hasColumn('key') ? <Table.Th>Key</Table.Th> : null}
            {hasColumn('tokens') ? <Table.Th>Tokens</Table.Th> : null}
            {hasColumn('cached') ? <Table.Th>Cached</Table.Th> : null}
            {hasColumn('speed') ? <Table.Th>Tokens/s</Table.Th> : null}
            {hasColumn('status') ? <Table.Th>Status</Table.Th> : null}
            {hasColumn('details') ? <Table.Th /> : null}
          </Table.Tr></Table.Thead>
          <Table.Tbody>{visibleLogs.map((log) => <Table.Tr key={log.id}>
            {hasColumn('time') ? <Table.Td data-label="Time">{formatDate(log.created_at)}</Table.Td> : null}
            {hasColumn('userId') ? <Table.Td data-label="User">{log.display_name ?? '—'}</Table.Td> : null}
            {hasColumn('username') ? <Table.Td data-label="Username">{log.username ?? '—'}</Table.Td> : null}
            {hasColumn('endpoint') ? <Table.Td data-label="Endpoint">{log.endpoint}</Table.Td> : null}
            {hasColumn('model') ? <Table.Td data-label="Model">{log.model ?? '—'}</Table.Td> : null}
            {hasColumn('key') ? <Table.Td data-label="Key">{log.api_key_prefix}</Table.Td> : null}
            {hasColumn('tokens') ? <Table.Td data-label="Tokens">{log.input_tokens}/{log.output_tokens}</Table.Td> : null}
            {hasColumn('cached') ? <Table.Td data-label="Cached">{log.cached_tokens ?? '—'}</Table.Td> : null}
            {hasColumn('speed') ? <Table.Td data-label="Tokens/s">{log.tokens_per_second != null ? log.tokens_per_second.toFixed(1) : '—'}</Table.Td> : null}
            {hasColumn('status') ? <Table.Td data-label="Status"><Badge color={log.status_code < 400 ? 'green' : 'red'}>{log.status_code}</Badge></Table.Td> : null}
            {hasColumn('details') ? <Table.Td data-label=""><Button size="xs" variant="default" onClick={() => setSelected(log)}>Details</Button></Table.Td> : null}
          </Table.Tr>)}</Table.Tbody>
        </Table>
	      </Table.ScrollContainer>
	      {data && data.total > 0 && data.matched === 0 ? <NoMatches search={debouncedSearch} filtered={filtersActive} /> : null}
	      {data?.total === 0 ? <EmptyState title="No logs found" description="Requests and desktop chat executions will appear here after clients call the API or users chat with a model." compact /> : null}
	    </Card>
    <Modal opened={selected !== null} onClose={() => setSelected(null)} title="Request details" size="xl" centered>
      {selected ? <Stack>
        <SimpleGrid cols={{ base: 1, sm: 2 }}>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Time</Text><Text>{formatDate(selected.created_at)}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>User</Text><Text>{selected.display_name ?? '-'}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Username</Text><Text>{selected.username ?? '-'}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Endpoint</Text><Text>{selected.endpoint}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Model</Text><Text>{selected.model ?? '-'}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Key</Text><Text>{selected.api_key_prefix}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Input tokens</Text><Text>{selected.input_tokens.toLocaleString()}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Output tokens</Text><Text>{selected.output_tokens.toLocaleString()}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Cached prompt tokens</Text><Text>{selected.cached_tokens != null ? selected.cached_tokens.toLocaleString() : '-'}</Text></Card>
          <Card withBorder><Text size="xs" c="dimmed" tt="uppercase" fw={800}>Tokens/s</Text><Text>{selected.tokens_per_second != null ? selected.tokens_per_second.toFixed(1) : '—'}</Text></Card>
        </SimpleGrid>
        {detail.error ? <ErrorCard message={detail.error} /> : null}
        {detailText ? <>
          <PromptBlock key={`in-${selected.id}`} label="Input" text={detailText.input_text} />
          <PromptBlock key={`out-${selected.id}`} label="Output" text={detailText.output_text} />
        </> : detail.error ? null : <Text c="dimmed" size="sm">Loading input and output…</Text>}
        {selected.error_message ? <ErrorCard message={selected.error_message} /> : null}
      </Stack> : null}
    </Modal>
  </Stack>;
}
