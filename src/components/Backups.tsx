import { Button, Card, Group, Stack, Table, Text, TextInput } from '@mantine/core';
import { useState } from 'react';

import { invoke } from '../lib/backend';
import { formatBytes, formatDate } from '../lib/format';
import type { BackupList, BackupRecord, UserAccount } from '../types';
import { useAsyncData } from '../hooks/useAsyncData';
import { useTableState } from '../hooks/useTableState';
import { Bi } from './Bi';
import { ConfirmModal, ErrorCard, NoMatches, TableControls } from './common';

const FOLDER_STORAGE = 'llmeter.backupFolder';

export function BackupsCard({ currentUser }: { currentUser: UserAccount }) {
  const [folder, setFolder] = useState(() => localStorage.getItem(FOLDER_STORAGE) ?? '');
  const [draft, setDraft] = useState(folder);
  const list = useAsyncData<BackupList>(() => invoke('list_backups', { folder: folder || null, requesterRole: currentUser.role }), [folder, currentUser.role]);
  const table = useTableState(list.data?.backups, (backup) => backup.name);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [target, setTarget] = useState<BackupRecord | null>(null);

  const applyFolder = () => {
    const next = draft.trim();
    localStorage.setItem(FOLDER_STORAGE, next);
    setDraft(next);
    setFolder(next);
  };
  const create = async () => {
    setError(null);
    setMessage(null);
    setBusy(true);
    try {
      const saved = await invoke<BackupRecord>('create_backup', { folder: folder || null, requesterRole: currentUser.role });
      setMessage(`Saved ${saved.name} (${formatBytes(saved.size_bytes)}).`);
      await list.reload();
    } catch (err) { setError(String(err)); } finally { setBusy(false); }
  };
  const restore = async () => {
    if (!target) return;
    setError(null);
    setMessage(null);
    setBusy(true);
    // On success the app restarts, so there is nothing to do after it.
    try {
      await invoke('restore_backup', { path: target.path, requesterRole: currentUser.role });
    } catch (err) { setError(String(err)); setTarget(null); setBusy(false); }
  };

  return (
    <Card withBorder className="appSettingsCard">
      <Stack gap="md">
        <Group justify="space-between" align="start" wrap="nowrap">
          <div>
            <Text component="h2" className="lbl cardTitle">Backup</Text>
            <Text c="dimmed" size="sm">A backup holds accounts, API keys, usage, request logs, prices, skills, settings and chats. Models and the HTTPS certificate are not in it. The file is not encrypted: keep it somewhere only admins can open, on another disk if you can.</Text>
          </div>
          <Button leftSection={<Bi name="download" />} loading={busy && !target} disabled={busy} onClick={() => void create()} style={{ flexShrink: 0 }}>Back up now</Button>
        </Group>
        {error || list.error ? <ErrorCard message={error ?? list.error ?? ''} /> : null}
        {message ? <Text c="green" size="sm" role="status">{message}</Text> : null}
        <form onSubmit={(e) => { e.preventDefault(); applyFolder(); }}>
          <Group align="end">
            <TextInput className="grow" label="Backup folder" description="Full path. Leave blank for the default folder. Backups found here are listed below." placeholder={list.data?.default_folder} value={draft} onChange={(e) => setDraft(e.currentTarget.value)} />
            <Button type="submit" variant="default" disabled={busy || draft.trim() === folder}>Use folder</Button>
            <Button variant="default" disabled={!list.data?.backups.length} onClick={() => void invoke('open_external_url', { url: `file://${folder || list.data?.default_folder}` })}>Open folder</Button>
          </Group>
        </form>
        <Group justify="end"><TableControls {...table.controls} searchPlaceholder="File name…" /></Group>
        <Table>
          <Table.Thead><Table.Tr><Table.Th>File</Table.Th><Table.Th>Saved</Table.Th><Table.Th>Size</Table.Th><Table.Th /></Table.Tr></Table.Thead>
          <Table.Tbody>{table.rows.map((backup) => (
            <Table.Tr key={backup.path}>
              <Table.Td><Text span size="sm" className="mono">{backup.name}</Text></Table.Td>
              <Table.Td>{formatDate(backup.created_at)}</Table.Td>
              <Table.Td>{formatBytes(backup.size_bytes)}</Table.Td>
              <Table.Td><Button size="xs" variant="default" disabled={busy} onClick={() => setTarget(backup)} aria-label={`Restore ${backup.name}`}>Restore</Button></Table.Td>
            </Table.Tr>
          ))}</Table.Tbody>
        </Table>
        {list.data && list.data.backups.length === 0 ? <Text size="sm" c="dimmed" ta="center">No backups in this folder yet.</Text> : null}
        {table.noMatches ? <NoMatches search={table.search} filtered={table.filtersActive} /> : null}
      </Stack>
      <ConfirmModal
        opened={Boolean(target)}
        title="Restore backup"
        message={<>Replace all current data with <Text span fw={700}>{target?.name}</Text>?</>}
        detail="Accounts, passwords, API keys, usage, logs, settings and chats go back to how they were in the backup. The current data is saved first as a before-restore backup in the default folder. LLMeter then restarts: loaded models stop, and you sign in with an account from the backup."
        confirmLabel="Restore and restart"
        busy={busy}
        onConfirm={() => void restore()}
        onCancel={() => setTarget(null)}
      />
    </Card>
  );
}
