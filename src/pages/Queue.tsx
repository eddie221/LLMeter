import { invoke } from '../lib/backend';
import { Badge, Card, Group, SimpleGrid, Stack, Table, Text } from '@mantine/core';
import { useEffect, useState } from 'react';

import type { QueueSnapshot, QueueTask, UserAccount } from '../types';
import { EmptyState, ErrorCard, Header, NoMatches, Segmented, TableControls } from '../components/common';
import { useAsyncData } from '../hooks/useAsyncData';
import { PHONE_WIDTH, useIsCompact } from '../hooks/useIsCompact';
import { useTableState } from '../hooks/useTableState';

const REFRESH_MS = 2000;

function formatWait(seconds: number) {
  const s = Math.max(0, seconds);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${s % 60}s`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

function sourceLabel(task: QueueTask) {
  if (task.endpoint === '/app/chat') return task.source === 'web' ? 'Chat (browser)' : 'Chat (desktop)';
  return `${task.endpoint} · key ${task.source}`;
}

function userLabel(task: QueueTask) {
  return task.username ?? (task.user_id === 0 ? 'Anonymous' : `User ${task.user_id}`);
}

export function QueuePage({ currentUser }: { currentUser: UserAccount }) {
  const isPhone = useIsCompact(PHONE_WIDTH);
  const isAdmin = currentUser.role === 'admin';
  const [scope, setScope] = useState<'mine' | 'all'>('mine');
  const { data, error, reload } = useAsyncData<QueueSnapshot>(
    () => invoke('queue_status', { requesterUserId: currentUser.id, requesterRole: currentUser.role, scope }),
    [currentUser.id, currentUser.role, scope],
  );
  // The queue changes from second to second, so keep it live while the page is open.
  useEffect(() => {
    const id = setInterval(() => { void reload(); }, REFRESH_MS);
    return () => clearInterval(id);
  }, [reload]);

  const tasks = data?.tasks ?? [];
  const models = data?.models ?? [];
  const now = data?.now ?? Math.floor(Date.now() / 1000);
  const showAll = isAdmin && scope === 'all';
  const queued = tasks.filter(t => t.state === 'queued');
  const running = tasks.filter(t => t.state === 'running');
  const tasksTable = useTableState(tasks, (task) => `${task.state} ${task.model} ${task.username ?? ''} ${sourceLabel(task)}`, {
    filters: [
      { key: 'state', label: 'Status', value: (task) => task.state, options: [{ value: 'running', label: 'Running' }, { value: 'queued', label: 'Waiting' }] },
      { key: 'model', label: 'Model', value: (task) => task.model, allLabel: 'All models' },
      showAll && { key: 'user', label: 'User', value: (task) => userLabel(task), allLabel: 'All users' },
      { key: 'source', label: 'From', value: (task) => sourceLabel(task) },
    ],
  });
  const myModels = showAll ? models : models.filter(m => tasks.some(t => t.model === m.model));

  return <Stack>
    <Header title="Queue" subtitle={showAll ? 'Every request waiting for or using a model right now.' : 'Your requests waiting for or using a model right now.'} onRefresh={reload} />
    {error ? <ErrorCard message={error} /> : null}
    {isAdmin ? (
      <Group className="filterRail">
        <Segmented<'mine' | 'all'>
          label="Whose requests"
          options={[{ value: 'mine', label: 'Mine' }, { value: 'all', label: 'All users' }]}
          value={scope}
          onSelect={setScope}
        />
      </Group>
    ) : null}

    <SimpleGrid cols={{ base: 1, sm: 3 }}>
      <Card withBorder className="queueStat">
        <Text size="sm" c="dimmed">Running</Text>
        <Text className="queueStatValue">{running.length}</Text>
      </Card>
      <Card withBorder className="queueStat">
        <Text size="sm" c="dimmed">Waiting</Text>
        <Text className="queueStatValue">{queued.length}</Text>
      </Card>
      <Card withBorder className="queueStat">
        <Text size="sm" c="dimmed">{showAll ? 'Longest wait' : 'Your earliest place in line'}</Text>
        <Text className="queueStatValue">
          {showAll
            ? (queued.length ? formatWait(now - Math.min(...queued.map(t => t.enqueued_at))) : '—')
            : (queued.length ? `#${Math.min(...queued.map(t => t.position ?? 1))}` : '—')}
        </Text>
      </Card>
    </SimpleGrid>

    {tasks.length === 0 ? (
      <EmptyState
        title="Nothing in the queue"
        description={showAll ? 'No requests are waiting for or using a model.' : 'You have no requests waiting for or using a model. Requests appear here while they wait their turn and while the model answers them.'}
      />
    ) : (
      <Card withBorder>
        <Group justify="space-between" mb="sm">
          <Text fw={700}>Requests</Text>
          <TableControls {...tasksTable.controls} searchPlaceholder={showAll ? 'Model, user, source…' : 'Model, source…'} />
        </Group>
        <Table.ScrollContainer minWidth={isPhone ? 0 : 760}>
          <Table className="stackTable" verticalSpacing="sm">
            <Table.Thead>
              <Table.Tr>
                <Table.Th>Status</Table.Th>
                <Table.Th>Model</Table.Th>
                {showAll ? <Table.Th>User</Table.Th> : null}
                <Table.Th>From</Table.Th>
                <Table.Th>Waited</Table.Th>
                <Table.Th>Running for</Table.Th>
              </Table.Tr>
            </Table.Thead>
            <Table.Tbody>
              {tasksTable.rows.map(task => {
                const waited = (task.started_at ?? now) - task.enqueued_at;
                return (
                  <Table.Tr key={task.id}>
                    <Table.Td data-label="Status">
                      {task.state === 'running'
                        ? <Badge color="green" variant="light">Running</Badge>
                        : <Badge color="orange" variant="light">#{task.position} in line</Badge>}
                    </Table.Td>
                    <Table.Td data-label="Model"><Text size="sm" ff="monospace">{task.model}</Text></Table.Td>
                    {showAll ? <Table.Td data-label="User">{userLabel(task)}</Table.Td> : null}
                    <Table.Td data-label="From"><Text size="sm" c="dimmed">{sourceLabel(task)}</Text></Table.Td>
                    <Table.Td data-label="Waited">{formatWait(waited)}</Table.Td>
                    <Table.Td data-label="Running for">{task.started_at ? formatWait(now - task.started_at) : '—'}</Table.Td>
                  </Table.Tr>
                );
              })}
            </Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        {tasksTable.noMatches ? <NoMatches search={tasksTable.search} filtered={tasksTable.filtersActive} /> : null}
      </Card>
    )}

    {myModels.length > 0 ? (
      <Card withBorder>
        <Text fw={700} mb="xs">Model load</Text>
        <Text size="sm" c="dimmed" mb="sm">All requests to these models, including other users'. Each model answers a set number of requests at once; the rest wait in arrival order.</Text>
        <Stack gap="xs">
          {myModels.map(m => (
            <Group key={m.model} justify="space-between" className="queueModelRow">
              <Text size="sm" ff="monospace">{m.model}</Text>
              <Group gap="xs">
                <Badge color="green" variant="light">{m.running}/{m.slots} running</Badge>
                <Badge color={m.queued ? 'orange' : 'gray'} variant="light">{m.queued} waiting</Badge>
              </Group>
            </Group>
          ))}
        </Stack>
      </Card>
    ) : null}
  </Stack>;
}
