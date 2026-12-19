import { invoke } from '../lib/backend';
import { Badge, Button, Card, Group, Modal, MultiSelect, Select, Table, Text, TextInput } from '@mantine/core';
import { useEffect, useMemo, useState } from 'react';

import type { DashboardScope, RequestStatusFilter, TimeRange, UsageDetail, UsageDetailModel, UserAccount } from '../types';
import { Bi } from '../components/Bi';
import { ErrorCard, NoMatches, Segmented, TableControls } from '../components/common';
import { timeRangeOptions } from '../constants';
import { useAsyncData } from '../hooks/useAsyncData';
import { useTableState } from '../hooks/useTableState';
import { PHONE_WIDTH, useIsCompact } from '../hooks/useIsCompact';
import { csvRow, dateKey, downloadTextFile, fillDailyUsageRange, formatCompact, formatDate, getTimeWindow, rangeLabel } from '../lib/format';
import { DateRangePicker, DonutCard, TrendAreaChart, buildSlices } from './Dashboard';
import type { DonutSlice, TrendMetric } from './Dashboard';

/** Which Overview donut opened the view; it picks the model table's first sort column. */
export type UsageDetailFocus = 'requests' | 'tokens' | 'io';

export type UsageDetailInitial = {
  scope: DashboardScope;
  filterUserId: string | null;
  model: string | null;
  timeRange: TimeRange;
  customStart: string;
  customEnd: string;
};

type SortKey = 'model' | 'requests' | 'share' | 'input_tokens' | 'output_tokens' | 'total' | 'per_request' | 'tps' | 'errors' | 'last_used';

const SORT_FOR_FOCUS: Record<UsageDetailFocus, SortKey> = { requests: 'requests', tokens: 'total', io: 'input_tokens' };

function sortValue(row: UsageDetailModel, key: SortKey): number | string {
  const total = row.input_tokens + row.output_tokens;
  switch (key) {
    case 'model': return row.model.toLowerCase();
    case 'requests': return row.requests;
    case 'share':
    case 'total': return total;
    case 'input_tokens': return row.input_tokens;
    case 'output_tokens': return row.output_tokens;
    case 'per_request': return row.requests ? total / row.requests : 0;
    case 'tps': return row.avg_tokens_per_second ?? -1;
    case 'errors': return row.errors;
    case 'last_used': return row.last_used;
  }
}

function userName(row: { username: string | null; display_name: string | null; user_id: number }) {
  return row.display_name || row.username || `User ${row.user_id}`;
}

export function UsageDetailModal({ opened, onClose, currentUser, users, focus, initial }: {
  opened: boolean;
  onClose: () => void;
  currentUser: UserAccount;
  users: UserAccount[];
  focus: UsageDetailFocus;
  initial: UsageDetailInitial;
}) {
  const isCompact = useIsCompact();
  const isPhone = useIsCompact(PHONE_WIDTH);
  const isAdmin = currentUser.role === 'admin';
  const [scope, setScope] = useState<DashboardScope>(initial.scope);
  const [filterUserId, setFilterUserId] = useState<string | null>(initial.filterUserId);
  const [models, setModels] = useState<string[]>(initial.model ? [initial.model] : []);
  const [timeRange, setTimeRange] = useState<TimeRange>(initial.timeRange);
  const [customStart, setCustomStart] = useState(initial.customStart);
  const [customEnd, setCustomEnd] = useState(initial.customEnd);
  const [customOpen, setCustomOpen] = useState(false);
  const [searchDraft, setSearchDraft] = useState('');
  const [search, setSearch] = useState('');
  const [chartTab, setChartTab] = useState<TrendMetric>('total_tokens');
  const [sort, setSort] = useState<{ key: SortKey; desc: boolean }>({ key: SORT_FOR_FOCUS[focus], desc: true });
  // Filters for the Requests table only (applied on the server, before its row limit).
  const [rowModel, setRowModel] = useState<string | null>(null);
  const [rowUser, setRowUser] = useState<string | null>(null);
  const [rowEndpoint, setRowEndpoint] = useState<string | null>(null);
  const [rowStatus, setRowStatus] = useState<RequestStatusFilter>('all');

  // Each time the view opens, start from the Overview's current filters.
  useEffect(() => {
    if (!opened) return;
    setScope(initial.scope);
    setFilterUserId(initial.filterUserId);
    setModels(initial.model ? [initial.model] : []);
    setTimeRange(initial.timeRange);
    setCustomStart(initial.customStart);
    setCustomEnd(initial.customEnd);
    setSearchDraft('');
    setSearch('');
    setSort({ key: SORT_FOR_FOCUS[focus], desc: true });
    setRowModel(null);
    setRowUser(null);
    setRowEndpoint(null);
    setRowStatus('all');
  }, [opened]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const id = setTimeout(() => setSearch(searchDraft.trim()), 300);
    return () => clearTimeout(id);
  }, [searchDraft]);

  const { startTs, endTs } = getTimeWindow(timeRange, customStart, customEnd);
  const modelKey = models.join('\n');
  const { data, error, loading, reload } = useAsyncData<UsageDetail>(
    () => invoke('usage_detail', {
      requesterUserId: currentUser.id,
      requesterRole: currentUser.role,
      filter: {
        scope, start_ts: startTs, end_ts: endTs, filter_user_id: filterUserId ? Number(filterUserId) : null, models, search,
        request_model: rowModel, request_user_id: rowUser ? Number(rowUser) : null, request_endpoint: rowEndpoint, request_status: rowStatus,
      },
    }),
    [currentUser.id, currentUser.role, scope, startTs, endTs, filterUserId, modelKey, search, rowModel, rowUser, rowEndpoint, rowStatus],
    opened,
  );

  const rangeText = rangeLabel(timeRange, customStart, customEnd);
  const modelUsage = data?.model_usage ?? [];
  const totalTokens = (data?.input_tokens ?? 0) + (data?.output_tokens ?? 0);
  const requestSlices = useMemo(() => buildSlices(modelUsage.map(m => ({ label: m.model, value: m.requests })), 7), [modelUsage]);
  const tokenSlices = useMemo(() => buildSlices(modelUsage.map(m => ({ label: m.model, value: m.input_tokens + m.output_tokens })), 7), [modelUsage]);
  const ioSlices: DonutSlice[] = [
    { label: 'Input', value: data?.input_tokens ?? 0, color: 'var(--accent)' },
    { label: 'Output', value: data?.output_tokens ?? 0, color: 'var(--cyan)' },
  ].filter(slice => slice.value > 0);
  const daily = useMemo(() => fillDailyUsageRange(data?.daily_usage ?? [], startTs, endTs), [data?.daily_usage, startTs, endTs]);

  const sortedModels = useMemo(() => [...modelUsage].sort((a, b) => {
    const av = sortValue(a, sort.key);
    const bv = sortValue(b, sort.key);
    const cmp = typeof av === 'string' ? av.localeCompare(String(bv)) : av - (bv as number);
    return sort.desc ? -cmp : cmp;
  }), [modelUsage, sort]);
  const modelTable = useTableState(sortedModels, (row) => row.model, {
    defaultShown: '10',
    filters: [
      { key: 'errors', label: 'Errors', value: (row) => (row.errors > 0 ? 'yes' : 'no'), options: [{ value: 'yes', label: 'With errors' }, { value: 'no', label: 'No errors' }] },
    ],
  });
  // Model, user, endpoint and status are filtered on the server (filter row below); search covers the loaded rows.
  const requestTable = useTableState(data?.requests, (row) => `${row.model} ${userName(row)} ${row.endpoint} ${row.api_key_prefix} ${row.status_code}`);
  const rowFiltersActive = rowModel !== null || rowUser !== null || rowEndpoint !== null || rowStatus !== 'all';
  // A new filter shows its first page.
  const rowFilter = <T,>(set: (value: T) => void) => (value: T) => { set(value); requestTable.controls.onPageChange(0); };
  const clearRowFilters = () => { setRowModel(null); setRowUser(null); setRowEndpoint(null); setRowStatus('all'); requestTable.controls.onPageChange(0); };
  const withCurrent = (values: string[], current: string | null) => (current && !values.includes(current) ? [...values, current] : values);
  const rowModelOptions = withCurrent(modelUsage.map(m => m.model).sort(), rowModel).map(m => ({ value: m, label: m }));
  const rowEndpointOptions = withCurrent(data?.request_endpoints ?? [], rowEndpoint).map(e => ({ value: e, label: e }));
  const rowUserOptions = (data?.request_users ?? []).map(u => ({ value: String(u.id), label: u.name }));
  if (rowUser && !rowUserOptions.some(o => o.value === rowUser)) rowUserOptions.push({ value: rowUser, label: users.find(u => String(u.id) === rowUser)?.display_name || 'Selected user' });
  const matchCount = data?.request_match_count ?? 0;

  const modelOptions = useMemo(() => Array.from(new Set([...(data?.available_models ?? []), ...models])).map(m => ({ value: m, label: m })), [data?.available_models, models]);
  const toggleModel = (model: string) => {
    if (model === 'Other') return;
    setModels(current => current.includes(model) ? current.filter(m => m !== model) : [...current, model]);
  };

  const scopeValue = scope === 'mine' ? 'mine' : filterUserId ? `user:${filterUserId}` : 'all';
  const scopeOptions = [
    ...(isAdmin ? [{ value: 'all', label: 'Everyone' }] : []),
    { value: 'mine', label: 'Only me' },
    ...(isAdmin ? users.filter(u => u.id !== currentUser.id).map(u => ({ value: `user:${u.id}`, label: u.display_name || u.username })) : []),
  ];
  const changeScope = (value: string | null) => {
    if (!value || value === 'all') { setScope('all'); setFilterUserId(null); return; }
    if (value === 'mine') { setScope('mine'); setFilterUserId(null); return; }
    setScope('all');
    setFilterUserId(value.slice(5));
  };
  const reset = () => {
    setModels([]);
    setSearchDraft('');
    setSearch('');
    setTimeRange('all');
    setCustomStart('');
    setCustomEnd('');
    clearRowFilters();
  };
  const filtersActive = models.length > 0 || search !== '' || timeRange !== 'all' || rowFiltersActive;

  const exportCsv = () => {
    if (!data) return;
    const csv = [
      ['Usage detail'],
      ['Range', rangeText],
      ['Models', models.length ? models.join(' | ') : 'All'],
      ['Search', search],
      ['Requests', data.request_count],
      ['Input tokens', data.input_tokens],
      ['Output tokens', data.output_tokens],
      ['Errors', data.error_count],
      [],
      ['Requests table filters'],
      ['Model', rowModel ?? 'All'],
      ['User', rowUser ? (rowUserOptions.find(o => o.value === rowUser)?.label ?? rowUser) : 'All'],
      ['Endpoint', rowEndpoint ?? 'All'],
      ['Status', rowStatus === 'ok' ? 'OK (below 400)' : rowStatus === 'error' ? 'Errors (400 and up)' : 'All'],
      ['Matching requests', data.request_match_count],
      [],
      ['Model', 'Requests', 'Input tokens', 'Output tokens', 'Total tokens', 'Errors', 'Avg tokens/s', 'Last used'],
      ...sortedModels.map(m => [m.model, m.requests, m.input_tokens, m.output_tokens, m.input_tokens + m.output_tokens, m.errors, m.avg_tokens_per_second?.toFixed(1) ?? '', new Date(m.last_used * 1000).toISOString()]),
      [],
      ['Time', 'Model', 'User', 'Endpoint', 'API key', 'Input tokens', 'Output tokens', 'Tokens/s', 'Status'],
      ...data.requests.map(r => [new Date(r.created_at * 1000).toISOString(), r.model, userName(r), r.endpoint, r.api_key_prefix, r.input_tokens, r.output_tokens, r.tokens_per_second?.toFixed(1) ?? '', r.status_code]),
    ].map(csvRow).join('\n');
    downloadTextFile(`llmeter-usage-detail-${dateKey(new Date())}.csv`, csv, 'text/csv;charset=utf-8');
  };

  const readouts = [
    { label: 'Requests', value: (data?.request_count ?? 0).toLocaleString() },
    { label: 'Total tokens', value: formatCompact(totalTokens) },
    { label: 'Input', value: formatCompact(data?.input_tokens ?? 0), tone: 'accent' },
    { label: 'Output', value: formatCompact(data?.output_tokens ?? 0), tone: 'cyan' },
    { label: 'Per request', value: data?.request_count ? formatCompact(Math.round(totalTokens / data.request_count)) : '—', unit: data?.request_count ? 'tok' : undefined },
    { label: 'Avg speed', value: data?.avg_tokens_per_second ? data.avg_tokens_per_second.toFixed(1) : '—', unit: data?.avg_tokens_per_second ? 'tok/s' : undefined },
    { label: 'Errors', value: (data?.error_count ?? 0).toLocaleString(), tone: data?.error_count ? 'red' : undefined },
  ];

  const sortHeader = (key: SortKey, label: string, numeric = true) => {
    const active = sort.key === key;
    return (
      <Table.Th className={numeric ? 'numCol' : undefined} aria-sort={active ? (sort.desc ? 'descending' : 'ascending') : 'none'}>
        <button type="button" className={active ? 'sortHeader active' : 'sortHeader'} onClick={() => setSort(s => ({ key, desc: s.key === key ? !s.desc : key !== 'model' }))}>
          {label}{active ? <Bi name={sort.desc ? 'caret-down-fill' : 'caret-up-fill'} /> : null}
        </button>
      </Table.Th>
    );
  };

  return (
    <Modal
      opened={opened}
      onClose={onClose}
      fullScreen={isCompact}
      size="min(1480px, calc(100vw - 48px))"
      centered
      title={<span className="modalTitle">Usage detail</span>}
      classNames={{ content: 'usageDetailContent', body: 'usageDetailBody' }}
    >
      <div className="usageDetail">
        <Group className="filterRail usageDetailFilters" gap="sm">
          {scopeOptions.length > 1 ? <Select size="sm" w={160} aria-label="Whose usage" data={scopeOptions} value={scopeValue} onChange={changeScope} allowDeselect={false} /> : null}
          <MultiSelect
            size="sm"
            className="usageDetailModels"
            aria-label="Models"
            placeholder={models.length ? undefined : 'All models'}
            data={modelOptions}
            value={models}
            onChange={setModels}
            searchable
            clearable
            maxDropdownHeight={280}
            nothingFoundMessage="No model in this range"
          />
          <Segmented<TimeRange>
            label="Time range"
            options={timeRangeOptions}
            value={timeRange}
            onSelect={(key) => { if (key === 'custom') setCustomOpen(true); setTimeRange(key); }}
          />
          <TextInput
            size="sm"
            className="usageDetailSearch"
            aria-label="Search requests"
            placeholder="Search prompt, reply, user, key, endpoint…"
            leftSection={<Bi name="search" />}
            value={searchDraft}
            onChange={(event) => setSearchDraft(event.currentTarget.value)}
          />
        </Group>
        <Group justify="space-between" align="center" className="usageDetailCaptionRow">
          <Text size="sm" c="dimmed" className="usageDetailCaption">
            {rangeText}{timeRange === 'custom' && customStart ? ` · ${customStart} → ${customEnd || customStart}` : ''}
            {models.length ? ` · ${models.length} model${models.length > 1 ? 's' : ''}` : ' · All models'}
            {search ? ` · matching “${search}”` : ''}
          </Text>
          <Group gap="xs">
            <Button variant="default" size="sm" onClick={reset} disabled={!filtersActive}>Reset</Button>
            <Button variant="default" size="sm" onClick={() => void reload()} leftSection={<Bi name="arrow-clockwise" />} loading={loading}>Refresh</Button>
            <Button variant="default" size="sm" onClick={exportCsv} leftSection={<Bi name="download" />} disabled={!data}>Export CSV</Button>
          </Group>
        </Group>

        {error ? <ErrorCard message={error} /> : null}

        <Card withBorder className="usageDetailReadouts">
          {readouts.map(item => (
            <div key={item.label} className="meterReadout">
              <span className="lbl">{item.label}</span>
              <b className={`num${item.tone ? ` tone-${item.tone}` : ''}`}>{item.value}{item.unit ? <em>{item.unit}</em> : null}</b>
            </div>
          ))}
        </Card>

        <div className="usageDetailDonuts">
          <DonutCard title="Requests by model" subtitle="Click a model to filter" slices={requestSlices} onSelect={toggleModel} selected={models} />
          <DonutCard title="Tokens by model" subtitle="Click a model to filter" slices={tokenSlices} onSelect={toggleModel} selected={models} />
          <DonutCard title="Input vs output" subtitle={rangeText} slices={ioSlices} />
        </div>

        <Card withBorder className="dailyUsagePanel">
          <Group justify="space-between" align="center" className="dailyUsageHeader">
            <Text component="h2" className="lbl cardTitle">Daily usage</Text>
            <div className="chartTabs">
              {([['total_tokens', 'Tokens'], ['requests', 'Requests'], ['input_tokens', 'Input'], ['output_tokens', 'Output']] as [TrendMetric, string][]).map(([key, label]) => <button key={key} type="button" className={chartTab === key ? 'chartTab active' : 'chartTab'} aria-pressed={chartTab === key} onClick={() => setChartTab(key)}>{label}</button>)}
            </div>
          </Group>
          <div className="trendBody">
            <TrendAreaChart points={daily} metric={chartTab} tone={chartTab === 'requests' ? 'green' : chartTab === 'output_tokens' ? 'cyan' : 'blue'} />
          </div>
        </Card>

        <Card withBorder>
          <Group justify="space-between" align="end">
            <div>
              <Text component="h2" className="lbl cardTitle">By model</Text>
              <Text size="sm" c="dimmed" mt={4}>{modelUsage.length} model{modelUsage.length === 1 ? '' : 's'} · click a name to filter</Text>
            </div>
            <TableControls {...modelTable.controls} searchPlaceholder="Model name…" />
          </Group>
          <Table.ScrollContainer minWidth={isPhone ? 0 : 980}>
            <Table mt="md" className="stackTable usageDetailTable">
              <Table.Thead>
                <Table.Tr>
                  {sortHeader('model', 'Model', false)}
                  {sortHeader('requests', 'Requests')}
                  {sortHeader('share', 'Token share')}
                  {sortHeader('input_tokens', 'Input')}
                  {sortHeader('output_tokens', 'Output')}
                  {sortHeader('total', 'Total')}
                  {sortHeader('per_request', 'Tok / req')}
                  {sortHeader('tps', 'Tok / s')}
                  {sortHeader('errors', 'Errors')}
                  {sortHeader('last_used', 'Last used')}
                </Table.Tr>
              </Table.Thead>
              <Table.Tbody>
                {modelTable.rows.map(row => {
                  const total = row.input_tokens + row.output_tokens;
                  const share = totalTokens > 0 ? total / totalTokens : 0;
                  const picked = models.includes(row.model);
                  return (
                    <Table.Tr key={row.model}>
                      <Table.Td data-label="Model">
                        <button type="button" className="linkButton" aria-pressed={picked} title={picked ? 'Remove from filter' : 'Show only this model'} onClick={() => toggleModel(row.model)}>{row.model}</button>
                      </Table.Td>
                      <Table.Td data-label="Requests" className="numCol num">{row.requests.toLocaleString()}</Table.Td>
                      <Table.Td data-label="Token share" className="numCol">
                        <div className="shareCell"><span className="shareBar" aria-hidden="true"><i style={{ width: `${Math.max(1, share * 100)}%` }} /></span><span className="num">{(share * 100).toFixed(1)}%</span></div>
                      </Table.Td>
                      <Table.Td data-label="Input" className="numCol num">{row.input_tokens.toLocaleString()}</Table.Td>
                      <Table.Td data-label="Output" className="numCol num">{row.output_tokens.toLocaleString()}</Table.Td>
                      <Table.Td data-label="Total" className="numCol num">{total.toLocaleString()}</Table.Td>
                      <Table.Td data-label="Tok / req" className="numCol num">{row.requests ? Math.round(total / row.requests).toLocaleString() : '—'}</Table.Td>
                      <Table.Td data-label="Tok / s" className="numCol num">{row.avg_tokens_per_second ? row.avg_tokens_per_second.toFixed(1) : '—'}</Table.Td>
                      <Table.Td data-label="Errors" className={row.errors ? 'numCol num tone-red' : 'numCol num'}>{row.errors}</Table.Td>
                      <Table.Td data-label="Last used" className="numCol">{formatDate(row.last_used)}</Table.Td>
                    </Table.Tr>
                  );
                })}
              </Table.Tbody>
            </Table>
          </Table.ScrollContainer>
          {data && modelUsage.length === 0 ? <Text size="sm" c="dimmed" ta="center" py="md">No requests match these filters.</Text> : null}
          {modelTable.noMatches ? <NoMatches search={modelTable.search} filtered={modelTable.filtersActive} /> : null}
        </Card>

        <Card withBorder>
          <Group justify="space-between" align="end">
            <div>
              <Text component="h2" className="lbl cardTitle">Requests</Text>
              <Text size="sm" c="dimmed" mt={4}>
                {data && matchCount > data.requests.length
                  ? `Newest ${data.requests.length.toLocaleString()} of ${matchCount.toLocaleString()}${rowFiltersActive ? ' matching' : ''} shown. Narrow the filters to see older ones.`
                  : rowFiltersActive
                    ? `${matchCount.toLocaleString()} of ${(data?.request_count ?? 0).toLocaleString()} requests`
                    : `${(data?.request_count ?? 0).toLocaleString()} request${data?.request_count === 1 ? '' : 's'}`}
              </Text>
            </div>
            <TableControls {...requestTable.controls} searchPlaceholder="Model, user, endpoint…" />
          </Group>
          <Group className="filterRail requestFilters" gap="sm" mt="md">
            <Select size="sm" w={220} aria-label="Filter requests by model" placeholder="All models" clearable searchable data={rowModelOptions} value={rowModel} onChange={rowFilter(setRowModel)} />
            {isAdmin ? <Select size="sm" w={180} aria-label="Filter requests by user" placeholder="All users" clearable searchable data={rowUserOptions} value={rowUser} onChange={rowFilter(setRowUser)} /> : null}
            <Select size="sm" w={200} aria-label="Filter requests by endpoint" placeholder="All endpoints" clearable data={rowEndpointOptions} value={rowEndpoint} onChange={rowFilter(setRowEndpoint)} />
            <Segmented<RequestStatusFilter>
              label="Filter requests by status"
              options={[{ value: 'all', label: 'All' }, { value: 'ok', label: 'OK' }, { value: 'error', label: 'Errors' }]}
              value={rowStatus}
              onSelect={rowFilter(setRowStatus)}
            />
            {rowFiltersActive ? <Button variant="subtle" size="sm" onClick={clearRowFilters} leftSection={<Bi name="x-lg" />}>Clear filters</Button> : null}
          </Group>
          <Table.ScrollContainer minWidth={isPhone ? 0 : 980}>
            <Table mt="md" className="stackTable usageDetailTable">
              <Table.Thead>
                <Table.Tr>
                  <Table.Th>Time</Table.Th>
                  <Table.Th>Model</Table.Th>
                  {isAdmin ? <Table.Th>User</Table.Th> : null}
                  <Table.Th>Endpoint</Table.Th>
                  <Table.Th className="numCol">Input</Table.Th>
                  <Table.Th className="numCol">Output</Table.Th>
                  <Table.Th className="numCol">Total</Table.Th>
                  <Table.Th className="numCol">Tok / s</Table.Th>
                  <Table.Th>Status</Table.Th>
                </Table.Tr>
              </Table.Thead>
              <Table.Tbody>
                {requestTable.rows.map(row => (
                  <Table.Tr key={row.id}>
                    <Table.Td data-label="Time" className="num">{formatDate(row.created_at)}</Table.Td>
                    <Table.Td data-label="Model"><span className="cellEllipsis" title={row.model}>{row.model}</span></Table.Td>
                    {isAdmin ? <Table.Td data-label="User">{userName(row)}</Table.Td> : null}
                    <Table.Td data-label="Endpoint" className="num">{row.endpoint}</Table.Td>
                    <Table.Td data-label="Input" className="numCol num">{row.input_tokens.toLocaleString()}</Table.Td>
                    <Table.Td data-label="Output" className="numCol num">{row.output_tokens.toLocaleString()}</Table.Td>
                    <Table.Td data-label="Total" className="numCol num">{(row.input_tokens + row.output_tokens).toLocaleString()}</Table.Td>
                    <Table.Td data-label="Tok / s" className="numCol num">{row.tokens_per_second ? row.tokens_per_second.toFixed(1) : '—'}</Table.Td>
                    <Table.Td data-label="Status"><Badge variant="light" color={row.status_code >= 400 ? 'red' : 'green'}>{row.status_code}</Badge></Table.Td>
                  </Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          </Table.ScrollContainer>
          {data && data.requests.length === 0 ? <Text size="sm" c="dimmed" ta="center" py="md">{rowFiltersActive && data.request_count > 0 ? 'No requests match the table filters.' : 'No requests match these filters.'}</Text> : null}
          {requestTable.noMatches ? <NoMatches search={requestTable.search} /> : null}
        </Card>
      </div>

      <Modal opened={customOpen} onClose={() => setCustomOpen(false)} title="Select date range" centered size="auto">
        <DateRangePicker
          start={customStart}
          end={customEnd}
          onApply={(start, end) => { setCustomStart(start); setCustomEnd(end); setTimeRange('custom'); setCustomOpen(false); }}
          onPreset={(start, end) => { setCustomStart(start); setCustomEnd(end); setTimeRange('custom'); setCustomOpen(false); }}
        />
      </Modal>
    </Modal>
  );
}
