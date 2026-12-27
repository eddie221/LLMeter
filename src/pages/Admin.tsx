import { invoke } from '../lib/backend';
import {
  Badge,
  Button,
  Card,
  Group,
  Modal,
  PasswordInput,
  Select,
  Stack,
  Switch,
  Table,
  Text,
  TextInput,
} from '@mantine/core';
import { useCallback, useMemo, useState } from 'react';

import type { ApiKeyRecord, AuthEventRecord, CreatedApiKey, TemporaryPassword, UsageLimit, UserAccount } from '../types';
import { ApiKeyCreatedModal, ConfirmModal, ErrorCard, Header, NoMatches, StatusToast, TableControls } from '../components/common';
import { Bi } from '../components/Bi';
import { LimitSummary, UsageLimitModal, type LimitTarget } from '../components/UsageLimits';
import { useAsyncData } from '../hooks/useAsyncData';
import { useTableState } from '../hooks/useTableState';
import { PasswordRules } from './Auth';
import { TemporaryPasswordModal } from '../components/RecoveryCodes';

const authEventLabels: Record<string, string> = {
  temporary_password_issued: 'Temporary password issued',
  temporary_password_replaced: 'Replaced temporary password',
  password_changed: 'Password changed',
  password_reset_on_computer: 'Reset on this computer',
  recovery_code_used: 'Reset with recovery code',
  recovery_codes_generated: 'New recovery codes',
  login_locked: 'Locked: too many wrong passwords',
  recovery_locked: 'Locked: too many wrong recovery codes',
};
const authEventSources: Record<string, string> = { desktop: 'Desktop app', web: 'Browser', cli: 'CLI' };

export function AdminPage({ currentUser }: { currentUser: UserAccount }) {
  const users = useAsyncData<UserAccount[]>(async () => (await invoke<UserAccount[]>('list_users', { requesterRole: currentUser.role })).filter((user) => !user.deleted), []);
  const keys = useAsyncData<ApiKeyRecord[]>(() => invoke('list_api_keys', { userId: null }), []);
  const authEvents = useAsyncData<AuthEventRecord[]>(() => invoke('list_auth_events', { requesterRole: currentUser.role }), []);
  const limits = useAsyncData<UsageLimit[]>(() => invoke('list_usage_limits', { requesterRole: currentUser.role }), []);
  const limitOf = (scope: 'user' | 'key', id: number) => limits.data?.find((limit) => limit.scope === scope && limit.target_id === id);
  const [limitTarget, setLimitTarget] = useState<LimitTarget | null>(null);
  const [resetTarget, setResetTarget] = useState<UserAccount | null>(null);
  const [resetting, setResetting] = useState(false);
  const [tempPassword, setTempPassword] = useState<{ user: UserAccount; result: TemporaryPassword } | null>(null);
  const emptyUser = { username: '', display_name: '', password: '', role: 'user' as 'admin' | 'user' };
  const [newUser, setNewUser] = useState(emptyUser);
  const [userDialogOpen, setUserDialogOpen] = useState(false);
  const [keyDialogOpen, setKeyDialogOpen] = useState(false);
  const [creatingUser, setCreatingUser] = useState(false);
  const [keyUserId, setKeyUserId] = useState<number | null>(null);
  const [keyLabel, setKeyLabel] = useState('');
  const [creatingKey, setCreatingKey] = useState(false);
  const [createdKey, setCreatedKey] = useState<{ secret: string; label: string; owner: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const closeToast = useCallback(() => setToast(null), []);
  const [adminDeleteTarget, setAdminDeleteTarget] = useState<{ type: 'user'; user: UserAccount } | { type: 'apiKey'; key: ApiKeyRecord } | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [editUserTarget, setEditUserTarget] = useState<UserAccount | null>(null);
  const [editUserDraft, setEditUserDraft] = useState<{ username: string; display_name: string; role: 'admin' | 'user' }>({ username: '', display_name: '', role: 'user' });
  const [editUserError, setEditUserError] = useState<string | null>(null);
  const [savingUser, setSavingUser] = useState(false);
  const userOptions = useMemo(() => (users.data ?? []).map((user) => ({ value: String(user.id), label: `${user.username} (${user.role})` })), [users.data]);
  const refresh = async () => { await users.reload(); await keys.reload(); await limits.reload(); await authEvents.reload(); };
  const confirmResetPassword = async () => {
    if (!resetTarget || resetting) return;
    setError(null);
    setResetting(true);
    try {
      const result = await invoke<TemporaryPassword>('admin_reset_password', { userId: resetTarget.id, requesterUserId: currentUser.id, requesterRole: currentUser.role });
      setTempPassword({ user: resetTarget, result });
      await refresh();
    } catch (err) { setError(String(err)); } finally { setResetting(false); setResetTarget(null); }
  };
  const canCreateUser = Boolean(newUser.username.trim() && newUser.display_name.trim() && newUser.password);

  const createUser = async () => {
    if (!canCreateUser || creatingUser) return;
    setError(null);
    setCreatingUser(true);
    try {
      await invoke('create_user', { input: newUser, requesterRole: currentUser.role });
      setToast(`Created user "${newUser.username}".`);
      setNewUser(emptyUser);
      setUserDialogOpen(false);
      await refresh();
    } catch (err) { setError(String(err)); } finally { setCreatingUser(false); }
  };
  const createKey = async () => {
    if (!keyUserId || creatingKey) return;
    setError(null);
    setCreatingKey(true);
    try {
      const label = keyLabel.trim() || 'Default';
      const result = await invoke<CreatedApiKey>('create_api_key', { userId: keyUserId, label });
      const owner = users.data?.find((user) => user.id === keyUserId);
      setCreatedKey({ secret: result.secret, label: result.record.label, owner: owner ? `${owner.display_name} (${owner.username})` : `User ${keyUserId}` });
      setKeyLabel('');
      setKeyDialogOpen(false);
      await refresh();
    } catch (err) { setError(String(err)); } finally { setCreatingKey(false); }
  };
  const toggleUser = async (user: UserAccount) => {
    setError(null);
    try {
      await invoke('update_user', { input: { ...user, enabled: !user.enabled, password: null }, requesterRole: currentUser.role });
      setToast(`${user.enabled ? 'Disabled' : 'Enabled'} user "${user.username}".`);
      await refresh();
    } catch (err) { setError(String(err)); }
  };
  const openEditUser = (user: UserAccount) => { setEditUserDraft({ username: user.username, display_name: user.display_name, role: user.role }); setEditUserError(null); setEditUserTarget(user); };
  const saveEditUser = async () => {
    if (!editUserTarget || savingUser) return;
    setEditUserError(null);
    setSavingUser(true);
    try {
      await invoke('update_user', { input: { ...editUserTarget, ...editUserDraft, password: null }, requesterRole: currentUser.role });
      setEditUserTarget(null);
      setToast(`Saved user "${editUserDraft.username}".`);
      await refresh();
    } catch (err) { setEditUserError(String(err)); } finally { setSavingUser(false); }
  };
  const confirmAdminDelete = async () => {
    if (!adminDeleteTarget) return;
    setError(null);
    setDeleting(true);
    try {
      if (adminDeleteTarget.type === 'user') {
        await invoke('delete_user', { userId: adminDeleteTarget.user.id, requesterRole: currentUser.role });
        setToast(`Deleted user "${adminDeleteTarget.user.username}".`);
        await refresh();
      } else {
        await invoke('delete_api_key', { keyId: adminDeleteTarget.key.id });
        setToast(`Deleted API key "${adminDeleteTarget.key.label}".`);
        await keys.reload();
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setDeleting(false);
      setAdminDeleteTarget(null);
    }
  };
  const usersTable = useTableState(users.data, (user) => `${user.id} ${user.username} ${user.display_name} ${user.role} ${user.enabled ? 'enabled' : 'disabled'}`, {
    filters: [
      { key: 'role', label: 'Role', value: (user) => user.role, options: [{ value: 'admin', label: 'Admin' }, { value: 'user', label: 'User' }] },
      { key: 'enabled', label: 'Enabled', value: (user) => (user.enabled ? 'yes' : 'no'), options: [{ value: 'yes', label: 'Enabled' }, { value: 'no', label: 'Disabled' }] },
    ],
  });
  const visibleUsers = usersTable.rows;
  const apiKeysTable = useTableState(keys.data, (key) => `${key.id} ${key.username ?? ''} ${key.display_name ?? ''} ${key.label} ${key.key_prefix}`, {
    filters: [
      { key: 'user', label: 'User', value: (key) => key.username ?? `User ${key.user_id}`, allLabel: 'All users' },
    ],
  });
  const visibleApiKeys = apiKeysTable.rows;
  const authEventsTable = useTableState(authEvents.data, (e) => `${e.username} ${authEventLabels[e.event] ?? e.event} ${e.actor ?? ''} ${authEventSources[e.source] ?? e.source}`, {
    filters: [
      { key: 'user', label: 'User', value: (e) => e.username, allLabel: 'All users' },
      { key: 'event', label: 'Event', value: (e) => e.event, options: [...new Set((authEvents.data ?? []).map((e) => e.event))].map((value) => ({ value, label: authEventLabels[value] ?? value })), allLabel: 'All events' },
      { key: 'source', label: 'From', value: (e) => e.source, options: Object.entries(authEventSources).map(([value, label]) => ({ value, label })), allLabel: 'Anywhere' },
    ],
  });
  const adminDeleteTitle = adminDeleteTarget?.type === 'user' ? 'Delete user' : 'Delete API key';
  const adminDeleteDescription = adminDeleteTarget?.type === 'user'
    ? <>Delete user <Text span fw={700}>{adminDeleteTarget.user.username}</Text> ({adminDeleteTarget.user.display_name})?</>
    : adminDeleteTarget?.type === 'apiKey'
      ? <>Delete API key <Text span fw={700}>{adminDeleteTarget.key.label}</Text> for {adminDeleteTarget.key.display_name ?? adminDeleteTarget.key.username ?? `User ${adminDeleteTarget.key.user_id}`}?</>
      : '';
  const adminDeleteDetail = adminDeleteTarget?.type === 'user'
    ? 'They can no longer sign in and their API keys stop working. Their usage, costs and request logs are kept. This cannot be undone.'
    : 'Apps using this key will stop working immediately. This cannot be undone.';

  return (
    <Stack>
      <Header
        title="Users & keys"
        subtitle="Accounts that can sign in, and the API keys apps use to call the server."
        onRefresh={refresh}
        actions={<>
          <Button variant="default" leftSection={<Bi name="key" />} onClick={() => { setError(null); setKeyDialogOpen(true); }}>New API key</Button>
          <Button leftSection={<Bi name="person-plus" />} onClick={() => { setError(null); setUserDialogOpen(true); }}>New user</Button>
        </>}
      />
      {error || users.error || keys.error || limits.error || authEvents.error ? <ErrorCard message={error ?? users.error ?? keys.error ?? limits.error ?? authEvents.error ?? ''} /> : null}
      <Modal opened={userDialogOpen} onClose={() => { if (!creatingUser) setUserDialogOpen(false); }} title="New user" centered>
        <form onSubmit={(e) => { e.preventDefault(); void createUser(); }}>
          <Stack>
            {error && userDialogOpen ? <ErrorCard message={error} /> : null}
            <TextInput label="Username" required autoComplete="off" data-autofocus value={newUser.username} onChange={(e) => setNewUser({ ...newUser, username: e.currentTarget.value })} />
            <TextInput label="True name" required autoComplete="off" value={newUser.display_name} onChange={(e) => setNewUser({ ...newUser, display_name: e.currentTarget.value })} />
            <PasswordInput label="Password" required autoComplete="new-password" value={newUser.password} onChange={(e) => setNewUser({ ...newUser, password: e.currentTarget.value })} />
            <PasswordRules password={newUser.password} />
            <Select label="Role" data={['admin', 'user']} allowDeselect={false} value={newUser.role} onChange={(value) => setNewUser({ ...newUser, role: (value ?? 'user') as 'admin' | 'user' })} />
            <Group justify="end">
              <Button variant="default" disabled={creatingUser} onClick={() => setUserDialogOpen(false)}>Cancel</Button>
              <Button type="submit" loading={creatingUser} disabled={!canCreateUser}>Create user</Button>
            </Group>
          </Stack>
        </form>
      </Modal>
      <Modal opened={keyDialogOpen} onClose={() => { if (!creatingKey) setKeyDialogOpen(false); }} title="New API key" centered>
        <form onSubmit={(e) => { e.preventDefault(); void createKey(); }}>
          <Stack>
            {error && keyDialogOpen ? <ErrorCard message={error} /> : null}
            <Select label="User" required searchable data-autofocus placeholder="Choose a user" nothingFoundMessage="No matching users" data={userOptions} value={keyUserId ? String(keyUserId) : null} onChange={(value) => setKeyUserId(value ? Number(value) : null)} />
            <TextInput label="Label" description="Where the key will be used. Leave blank for “Default”." placeholder="Example: Claude Code on laptop" maxLength={80} value={keyLabel} onChange={(e) => setKeyLabel(e.currentTarget.value)} />
            <Text size="sm" c="dimmed">The full key is shown once, right after you create it.</Text>
            <Group justify="end">
              <Button variant="default" disabled={creatingKey} onClick={() => setKeyDialogOpen(false)}>Cancel</Button>
              <Button type="submit" loading={creatingKey} disabled={!keyUserId}>Create key</Button>
            </Group>
          </Stack>
        </form>
      </Modal>
      <Card withBorder>
        <Group justify="space-between">
          <Text component="h2" className="lbl cardTitle">Users</Text>
          <TableControls {...usersTable.controls} searchPlaceholder="Name, role…" />
        </Group>
        <Table.ScrollContainer minWidth={1080}>
          <Table highlightOnHover>
            <Table.Thead><Table.Tr><Table.Th>ID</Table.Th><Table.Th>Username</Table.Th><Table.Th>True name</Table.Th><Table.Th>Role</Table.Th><Table.Th>Enabled</Table.Th><Table.Th>Limits</Table.Th><Table.Th>Actions</Table.Th></Table.Tr></Table.Thead>
            <Table.Tbody>{visibleUsers.map((user) => {
              const isSelf = user.id === currentUser.id;
              return (
                <Table.Tr key={user.id}>
                  <Table.Td><Text size="sm" c="dimmed" className="mono">{user.id}</Text></Table.Td>
                  <Table.Td>{user.username}{isSelf ? <Text span size="xs" c="dimmed"> (you)</Text> : null}</Table.Td>
                  <Table.Td>{user.display_name}</Table.Td>
                  <Table.Td><Group gap={6} wrap="nowrap"><Badge color={user.role === 'admin' ? 'amber' : 'gray'} variant="outline">{user.role}</Badge>{user.must_change_password ? <Badge color="gray" variant="light" title="Signed in with a temporary password; must choose a new one">Temp password</Badge> : null}</Group></Table.Td>
                  <Table.Td><Switch size="sm" checked={user.enabled} disabled={isSelf} onChange={() => void toggleUser(user)} aria-label={`${user.enabled ? 'Disable' : 'Enable'} ${user.username}`} title={isSelf ? 'You cannot disable your own account' : undefined} /></Table.Td>
                  <Table.Td><LimitSummary limit={limitOf('user', user.id)} /></Table.Td>
                  <Table.Td><Group gap="xs"><Button size="xs" variant="default" onClick={() => openEditUser(user)} aria-label={`Edit ${user.username}`}>Edit</Button><Button size="xs" variant="default" onClick={() => setLimitTarget({ scope: 'user', id: user.id, name: user.username })} aria-label={`Usage limits for ${user.username}`}>Limits</Button><Button size="xs" variant="default" disabled={isSelf} title={isSelf ? 'Change your own password in Profile' : undefined} onClick={() => setResetTarget(user)} aria-label={`Reset password for ${user.username}`}>Reset password</Button><Button size="xs" color="red" variant="light" disabled={isSelf} title={isSelf ? 'You cannot delete your own account' : undefined} onClick={() => setAdminDeleteTarget({ type: 'user', user })} aria-label={`Delete ${user.username}`}>Delete</Button></Group></Table.Td>
                </Table.Tr>
              );
            })}</Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        {usersTable.noMatches ? <NoMatches search={usersTable.search} filtered={usersTable.filtersActive} /> : null}
      </Card>
      <Card withBorder>
        <Group justify="space-between">
          <Text component="h2" className="lbl cardTitle">API keys</Text>
          <TableControls {...apiKeysTable.controls} searchPlaceholder="User, label, prefix…" />
        </Group>
        <Table.ScrollContainer minWidth={920}>
          <Table>
            <Table.Thead><Table.Tr><Table.Th>ID</Table.Th><Table.Th>Username</Table.Th><Table.Th>True name</Table.Th><Table.Th>Label</Table.Th><Table.Th>Prefix</Table.Th><Table.Th>Limits</Table.Th><Table.Th /></Table.Tr></Table.Thead>
            <Table.Tbody>{visibleApiKeys.map((key) => (
              <Table.Tr key={key.id}>
                <Table.Td><Text size="sm" c="dimmed" className="mono">{key.id}</Text></Table.Td>
                <Table.Td>{key.username ?? `User ${key.user_id}`}</Table.Td>
                <Table.Td>{key.display_name ?? '—'}</Table.Td>
                <Table.Td>{key.label}</Table.Td>
                <Table.Td><Text span size="sm" className="mono">{key.key_prefix}…</Text></Table.Td>
                <Table.Td><LimitSummary limit={limitOf('key', key.id)} /></Table.Td>
                <Table.Td><Group gap="xs" wrap="nowrap"><Button size="xs" variant="default" onClick={() => setLimitTarget({ scope: 'key', id: key.id, name: key.label })} aria-label={`Usage limits for API key ${key.label}`}>Limits</Button><Button size="xs" color="red" variant="light" onClick={() => setAdminDeleteTarget({ type: 'apiKey', key })} aria-label={`Delete API key ${key.label}`}>Delete</Button></Group></Table.Td>
              </Table.Tr>
            ))}</Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        {keys.data && keys.data.length === 0 ? <Text size="sm" c="dimmed" ta="center" py="md">No API keys yet.</Text> : null}
        {apiKeysTable.noMatches ? <NoMatches search={apiKeysTable.search} filtered={apiKeysTable.filtersActive} /> : null}
      </Card>
      <Card withBorder>
        <Group justify="space-between">
          <Text component="h2" className="lbl cardTitle">Password activity</Text>
          <TableControls {...authEventsTable.controls} searchPlaceholder="User, event…" />
        </Group>
        <Table.ScrollContainer minWidth={760}>
          <Table>
            <Table.Thead><Table.Tr><Table.Th>Time</Table.Th><Table.Th>User</Table.Th><Table.Th>Event</Table.Th><Table.Th>By</Table.Th><Table.Th>From</Table.Th></Table.Tr></Table.Thead>
            <Table.Tbody>{authEventsTable.rows.map((e) => (
              <Table.Tr key={e.id}>
                <Table.Td><Text size="sm" c="dimmed">{new Date(e.created_at * 1000).toLocaleString()}</Text></Table.Td>
                <Table.Td>{e.username}</Table.Td>
                <Table.Td>{authEventLabels[e.event] ?? e.event}</Table.Td>
                <Table.Td>{e.actor ?? '—'}</Table.Td>
                <Table.Td>{authEventSources[e.source] ?? '—'}</Table.Td>
              </Table.Tr>
            ))}</Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        {authEvents.data && authEvents.data.length === 0 ? <Text size="sm" c="dimmed" ta="center" py="md">No password resets or lockouts yet.</Text> : null}
        {authEventsTable.noMatches ? <NoMatches search={authEventsTable.search} filtered={authEventsTable.filtersActive} /> : null}
      </Card>
      <UsageLimitModal
        target={limitTarget}
        limit={limitTarget ? limitOf(limitTarget.scope, limitTarget.id) : undefined}
        currentUser={currentUser}
        onClose={() => setLimitTarget(null)}
        onSaved={() => { setToast(`Saved limits for "${limitTarget?.name}".`); setLimitTarget(null); void limits.reload(); }}
      />
      <ConfirmModal
        opened={Boolean(resetTarget)}
        title="Reset password"
        message={<>Give <Text span fw={700}>{resetTarget?.username}</Text> ({resetTarget?.display_name}) a temporary password?</>}
        detail="Their current password stops working and their browser sessions are signed out. The temporary password works once, for 24 hours, and they must choose a new password when they sign in. Their API keys keep working."
        confirmLabel="Reset password"
        busy={resetting}
        onConfirm={() => void confirmResetPassword()}
        onCancel={() => setResetTarget(null)}
      />
      <TemporaryPasswordModal result={tempPassword?.result ?? null} username={tempPassword?.user.username ?? ''} onClose={() => setTempPassword(null)} />
      <ConfirmModal
        opened={Boolean(adminDeleteTarget)}
        title={adminDeleteTitle}
        message={adminDeleteDescription}
        detail={adminDeleteDetail}
        confirmLabel={adminDeleteTarget?.type === 'user' ? 'Delete user' : 'Delete API key'}
        busy={deleting}
        onConfirm={() => void confirmAdminDelete()}
        onCancel={() => setAdminDeleteTarget(null)}
      />
      <Modal opened={Boolean(editUserTarget)} onClose={() => { if (!savingUser) setEditUserTarget(null); }} title="Edit user" centered>
        <form onSubmit={(e) => { e.preventDefault(); void saveEditUser(); }}>
          <Stack>
            {editUserError ? <ErrorCard message={editUserError} /> : null}
            <TextInput label="Username" required data-autofocus value={editUserDraft.username} onChange={(e) => setEditUserDraft({ ...editUserDraft, username: e.currentTarget.value })} />
            <TextInput label="True name" required value={editUserDraft.display_name} onChange={(e) => setEditUserDraft({ ...editUserDraft, display_name: e.currentTarget.value })} />
            <Select label="Role" data={['admin', 'user']} allowDeselect={false} disabled={editUserTarget?.id === currentUser.id} description={editUserTarget?.id === currentUser.id ? 'You cannot change your own role.' : undefined} value={editUserDraft.role} onChange={(value) => setEditUserDraft({ ...editUserDraft, role: (value ?? 'user') as 'admin' | 'user' })} />
            <Group justify="end">
              <Button variant="default" disabled={savingUser} onClick={() => setEditUserTarget(null)}>Cancel</Button>
              <Button type="submit" loading={savingUser} disabled={!editUserDraft.username.trim() || !editUserDraft.display_name.trim()}>Save</Button>
            </Group>
          </Stack>
        </form>
      </Modal>
      <ApiKeyCreatedModal secret={createdKey?.secret ?? null} label={createdKey?.label} owner={createdKey?.owner} onClose={() => setCreatedKey(null)} />
      {toast ? <StatusToast message={toast} onClose={closeToast} /> : null}
    </Stack>
  );
}
