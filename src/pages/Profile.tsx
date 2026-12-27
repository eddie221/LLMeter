import { invoke, isWeb } from '../lib/backend';
import {
  Button,
  Card,
  Group,
  Modal,
  PasswordInput,
  Stack,
  Table,
  Text,
  TextInput,
  Title,
} from '@mantine/core';
import { useCallback, useState } from 'react';

import type { ApiKeyRecord, CreatedApiKey, UserAccount } from '../types';
import { ApiKeyCreatedModal, ConfirmModal, ErrorCard, Header, NoMatches, StatusToast, TableControls } from '../components/common';
import { useAsyncData } from '../hooks/useAsyncData';
import { useTableState } from '../hooks/useTableState';
import { PasswordRules } from './Auth';
import { Bi } from '../components/Bi';
import { RecoveryCodesCard } from '../components/RecoveryCodes';

export function ProfilePage({ currentUser, onUpdateUser }: { currentUser: UserAccount; onUpdateUser: (u: UserAccount) => void }) {
  const keys = useAsyncData<ApiKeyRecord[]>(() => invoke('list_api_keys', { userId: currentUser.id }), [currentUser.id]);
  const [username, setUsername] = useState(currentUser.username);
  const [displayName, setDisplayName] = useState(currentUser.display_name);
  const [password, setPassword] = useState('');
  const [currentPassword, setCurrentPassword] = useState('');
  const [saveError, setSaveError] = useState<string | null>(null);
  const [createdKey, setCreatedKey] = useState<{ secret: string; label: string } | null>(null);
  const [keyModalOpen, setKeyModalOpen] = useState(false);
  const [keyDescription, setKeyDescription] = useState('');
  const [keyError, setKeyError] = useState<string | null>(null);
  const [creatingKey, setCreatingKey] = useState(false);
  const [keyToDelete, setKeyToDelete] = useState<ApiKeyRecord | null>(null);
  const [deletingKey, setDeletingKey] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const closeToast = useCallback(() => setToast(null), []);
  const profileKeysTable = useTableState(keys.data, (key) => `${key.label} ${key.key_prefix}`, {
    filters: [{ key: 'label', label: 'Label', value: (key) => key.label, allLabel: 'All labels' }],
  });
  const visibleProfileKeys = profileKeysTable.rows;

  const saveProfile = async () => {
    setSaveError(null);
    try {
      const updated = await invoke<UserAccount>('update_user', {
        input: { id: currentUser.id, username, display_name: displayName, role: currentUser.role, enabled: currentUser.enabled, password: null },
        requesterRole: currentUser.role,
      });
      onUpdateUser(updated);
      if (password) {
        await invoke('change_password', { input: { username, current_password: currentPassword, new_password: password } });
        // Changing the password ends every web session, this one included.
        if (isWeb) await invoke('login', { input: { username, password } });
      }
      setPassword('');
      setCurrentPassword('');
      setToast('Profile saved.');
    } catch (err) { setSaveError(String(err)); }
  };

  const openKeyModal = () => { setKeyError(null); setKeyDescription(''); setKeyModalOpen(true); };

  const createKey = async () => {
    if (creatingKey) return;
    setKeyError(null);
    setCreatingKey(true);
    try {
      const label = keyDescription.trim() || 'Personal key';
      const result = await invoke<CreatedApiKey>('create_api_key', { userId: currentUser.id, label });
      setKeyModalOpen(false);
      setKeyDescription('');
      setCreatedKey({ secret: result.secret, label: result.record.label });
      await keys.reload();
    } catch (err) { setKeyError(String(err)); } finally { setCreatingKey(false); }
  };

  const confirmDeleteKey = async () => {
    if (!keyToDelete) return;
    setSaveError(null);
    setDeletingKey(true);
    try {
      await invoke('delete_api_key', { keyId: keyToDelete.id });
      setToast(`Deleted API key "${keyToDelete.label}".`);
      setKeyToDelete(null);
      await keys.reload();
    } catch (err) { setSaveError(String(err)); setKeyToDelete(null); } finally { setDeletingKey(false); }
  };

  return (
    <Stack>
      <Header title="Profile" subtitle="Your account and your personal API keys." />
      {saveError ? <ErrorCard message={saveError} /> : null}
      <div className="profileGrid">
      <Card withBorder>
        <Stack>
          <TextInput label="Username" value={username} onChange={e => setUsername(e.currentTarget.value)} />
          <TextInput label="True name" value={displayName} onChange={e => setDisplayName(e.currentTarget.value)} />
          <PasswordInput label="New password" description="Leave blank to keep current password." value={password} onChange={e => setPassword(e.currentTarget.value)} />
          {password && <>
            <PasswordRules password={password} />
            <PasswordInput label="Current password" required autoComplete="current-password" value={currentPassword} onChange={e => setCurrentPassword(e.currentTarget.value)} />
          </>}
          <Group>
            <Text size="sm" c="dimmed">Role: <Text span c="var(--text)">{currentUser.role}</Text></Text>
            <Text size="sm" c="dimmed" className="profileUid">User ID: <Text span className="mono" c="var(--text)">{currentUser.uid}</Text></Text>
          </Group>
          <Group justify="end"><Button onClick={saveProfile} disabled={!username.trim() || !displayName.trim() || (Boolean(password) && !currentPassword)}>Save changes</Button></Group>
        </Stack>
      </Card>
      <RecoveryCodesCard currentUser={currentUser} onToast={setToast} />
      </div>
      <Card withBorder>
        <Group justify="space-between" align="center">
          <Text component="h2" className="lbl cardTitle">Personal API keys</Text>
          <Button onClick={openKeyModal} leftSection={<Bi name="plus-lg" />}>New API key</Button>
        </Group>
        <Group justify="end" mt="sm"><TableControls {...profileKeysTable.controls} searchPlaceholder="Label or prefix…" /></Group>
        <Table mt="md" className="stackTable">
          <Table.Thead><Table.Tr><Table.Th>Label</Table.Th><Table.Th>Prefix</Table.Th><Table.Th /></Table.Tr></Table.Thead>
          <Table.Tbody>{visibleProfileKeys.map((key) => <Table.Tr key={key.id}><Table.Td data-label="Label">{key.label}</Table.Td><Table.Td data-label="Prefix"><Text span size="sm" className="mono">{key.key_prefix}…</Text></Table.Td><Table.Td data-label=""><Button size="xs" color="red" variant="light" onClick={() => setKeyToDelete(key)}>Delete</Button></Table.Td></Table.Tr>)}</Table.Tbody>
        </Table>
        {keys.data && keys.data.length === 0 ? <Text size="sm" c="dimmed" ta="center" py="md">No API keys yet. Create one to call the API from other apps.</Text> : null}
        {profileKeysTable.noMatches ? <NoMatches search={profileKeysTable.search} filtered={profileKeysTable.filtersActive} /> : null}
      </Card>
      <Modal opened={keyModalOpen} onClose={() => { if (!creatingKey) setKeyModalOpen(false); }} title="New API key" centered>
        <form onSubmit={(e) => { e.preventDefault(); void createKey(); }}>
          <Stack>
            {keyError ? <ErrorCard message={keyError} /> : null}
            <TextInput label="Label" description="A name to remember where the key is used. Leave blank for “Personal key”." placeholder="Example: Local test app" value={keyDescription} onChange={(e) => setKeyDescription(e.currentTarget.value)} data-autofocus maxLength={80} />
            <Group justify="end">
              <Button variant="default" disabled={creatingKey} onClick={() => setKeyModalOpen(false)}>Cancel</Button>
              <Button type="submit" loading={creatingKey}>Create key</Button>
            </Group>
          </Stack>
        </form>
      </Modal>
      <ApiKeyCreatedModal secret={createdKey?.secret ?? null} label={createdKey?.label} onClose={() => setCreatedKey(null)} />
      <ConfirmModal
        opened={Boolean(keyToDelete)}
        title="Delete API key"
        message={<>Delete API key <Text span fw={700}>{keyToDelete?.label}</Text>?</>}
        detail="Apps using this key will stop working immediately. This cannot be undone."
        confirmLabel="Delete key"
        busy={deletingKey}
        onConfirm={() => void confirmDeleteKey()}
        onCancel={() => setKeyToDelete(null)}
      />
      {toast ? <StatusToast message={toast} onClose={closeToast} /> : null}
    </Stack>
  );
}
