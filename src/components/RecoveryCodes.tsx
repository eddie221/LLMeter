import { Button, Card, CopyButton, Group, Modal, PasswordInput, Stack, Text } from '@mantine/core';
import { useEffect, useState } from 'react';

import { invoke } from '../lib/backend';
import type { RecoveryCodeStatus, UserAccount } from '../types';
import { Bi } from './Bi';
import { ErrorCard } from './common';

function selectContents(element: HTMLElement) {
  const range = document.createRange();
  range.selectNodeContents(element);
  const sel = window.getSelection();
  sel?.removeAllRanges();
  sel?.addRange(range);
}

function downloadText(fileName: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = fileName;
  link.click();
  URL.revokeObjectURL(url);
}

/** Shows freshly made recovery codes once. LLMeter keeps only their hashes. */
export function RecoveryCodesModal({ codes, username, onClose }: { codes: string[] | null; username: string; onClose: () => void }) {
  const [saved, setSaved] = useState(false);
  useEffect(() => { setSaved(false); }, [codes]);
  const text = codes
    ? `LLMeter recovery codes for ${username}\nEach code resets your password once.\n\n${codes.join('\n')}\n`
    : '';
  return (
    <Modal opened={Boolean(codes)} onClose={onClose} title="Recovery codes" centered size="md"
      closeOnClickOutside={false} closeOnEscape={false} withCloseButton={false}>
      <Stack>
        <div className="keyWarning" role="note">
          <Bi name="exclamation-triangle" />
          <span>Save these somewhere safe, such as a password manager. If you forget your password, one code lets you set a new one. Each code works once, and this is the only time they are shown.</span>
        </div>
        <div className="keyWell well">
          <Group justify="space-between" align="center" mb={8} wrap="nowrap">
            <Text className="lbl" id="recoveryCodesLabel">{username}</Text>
            <Group gap="xs" wrap="nowrap">
              <Button size="xs" variant="default" leftSection={<Bi name="download" />} onClick={() => { downloadText(`llmeter-recovery-codes-${username}.txt`, text); setSaved(true); }}>Download</Button>
              <CopyButton value={text} timeout={2000}>
                {({ copied, copy }) => (
                  <Button size="xs" color={copied ? 'green' : undefined} leftSection={<Bi name={copied ? 'check-lg' : 'copy'} />} onClick={() => { copy(); setSaved(true); }}>
                    {copied ? 'Copied' : 'Copy all'}
                  </Button>
                )}
              </CopyButton>
            </Group>
          </Group>
          <div className="recoveryCodeGrid mono" role="textbox" aria-readonly="true" aria-labelledby="recoveryCodesLabel" tabIndex={0}
            onFocus={(event) => selectContents(event.currentTarget)}>
            {codes?.map((code) => <span key={code}>{code}</span>)}
          </div>
        </div>
        <Group justify="end" className="modalFooter">
          <Button onClick={onClose} variant={saved ? 'filled' : 'default'}>{saved ? 'Done' : 'I saved the codes'}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}

/** Shows a temporary password an admin just issued. */
export function TemporaryPasswordModal({ result, username, onClose }: { result: { password: string; expires_at: number } | null; username: string; onClose: () => void }) {
  const expires = result ? new Date(result.expires_at * 1000).toLocaleString() : '';
  return (
    <Modal opened={Boolean(result)} onClose={onClose} title="Temporary password" centered size="md"
      closeOnClickOutside={false} closeOnEscape={false} withCloseButton={false}>
      <Stack>
        <Text size="sm">Give this to <Text span fw={700}>{username}</Text>. When they sign in with it, they must choose a new password before they can continue.</Text>
        <div className="keyWell well">
          <Group justify="space-between" align="center" mb={8} wrap="nowrap">
            <Text className="lbl" id="tempPasswordLabel">One-time password</Text>
            <CopyButton value={result?.password ?? ''} timeout={2000}>
              {({ copied, copy }) => (
                <Button size="xs" color={copied ? 'green' : undefined} leftSection={<Bi name={copied ? 'check-lg' : 'copy'} />} onClick={copy}>
                  {copied ? 'Copied' : 'Copy'}
                </Button>
              )}
            </CopyButton>
          </Group>
          <div className="apiKeySecret mono" role="textbox" aria-readonly="true" aria-labelledby="tempPasswordLabel" tabIndex={0}
            onFocus={(event) => selectContents(event.currentTarget)}>
            {result?.password}
          </div>
        </div>
        <Text size="sm" c="dimmed">It stops working at {expires}. Their browser sessions were signed out; their API keys keep working.</Text>
        <Group justify="end" className="modalFooter">
          <Button onClick={onClose}>Done</Button>
        </Group>
      </Stack>
    </Modal>
  );
}

/** Profile card: how many recovery codes are left, and a way to make a new set. */
export function RecoveryCodesCard({ currentUser, onToast }: { currentUser: UserAccount; onToast: (message: string) => void }) {
  const [status, setStatus] = useState<RecoveryCodeStatus | null>(null);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [password, setPassword] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [codes, setCodes] = useState<string[] | null>(null);

  const load = async () => {
    try { setStatus(await invoke<RecoveryCodeStatus>('recovery_code_status', { userId: currentUser.id })); } catch (err) { setError(String(err)); }
  };
  useEffect(() => { void load(); }, [currentUser.id]);

  const generate = async () => {
    if (!password || busy) return;
    setError(null);
    setBusy(true);
    try {
      const fresh = await invoke<string[]>('generate_recovery_codes', { userId: currentUser.id, password });
      setConfirmOpen(false);
      setPassword('');
      setCodes(fresh);
      await load();
    } catch (err) { setError(String(err)); } finally { setBusy(false); }
  };

  const hasCodes = (status?.total ?? 0) > 0;
  const remaining = status?.remaining ?? 0;
  return (
    <Card withBorder>
      <Group justify="space-between" align="center">
        <Text component="h2" className="lbl cardTitle">Recovery codes</Text>
        <Button variant={hasCodes ? 'default' : 'filled'} leftSection={<Bi name="shield-lock" />} onClick={() => { setError(null); setPassword(''); setConfirmOpen(true); }}>
          {hasCodes ? 'Make new codes' : 'Set up recovery codes'}
        </Button>
      </Group>
      <Text size="sm" c="dimmed" mt="sm">
        {!status ? 'Loading…'
          : !hasCodes ? 'No recovery codes yet. If you forget your password, a recovery code lets you set a new one from the sign-in screen without asking an admin.'
            : `${remaining} of ${status.total} codes left${status.generated_at ? `, made ${new Date(status.generated_at * 1000).toLocaleDateString()}` : ''}. Making new codes cancels the old ones.`}
      </Text>
      {hasCodes && remaining <= 2 ? <Text size="sm" c="var(--accent)" mt={4}>{remaining === 0 ? 'All codes are used up.' : 'Only a few codes are left.'} Make a new set.</Text> : null}
      {error && !confirmOpen ? <ErrorCard message={error} /> : null}
      <Modal opened={confirmOpen} onClose={() => { if (!busy) setConfirmOpen(false); }} title={hasCodes ? 'Make new recovery codes' : 'Set up recovery codes'} centered>
        <form onSubmit={(e) => { e.preventDefault(); void generate(); }}>
          <Stack>
            {error ? <ErrorCard message={error} /> : null}
            <Text size="sm">{hasCodes ? 'Your current codes stop working. ' : ''}Enter your password to see {hasCodes ? 'the new' : 'your'} codes.</Text>
            <PasswordInput label="Current password" autoComplete="current-password" data-autofocus value={password} onChange={(e) => setPassword(e.currentTarget.value)} />
            <Group justify="end">
              <Button variant="default" disabled={busy} onClick={() => setConfirmOpen(false)}>Cancel</Button>
              <Button type="submit" loading={busy} disabled={!password}>Show codes</Button>
            </Group>
          </Stack>
        </form>
      </Modal>
      <RecoveryCodesModal codes={codes} username={currentUser.username} onClose={() => { setCodes(null); onToast('Recovery codes saved.'); }} />
    </Card>
  );
}
