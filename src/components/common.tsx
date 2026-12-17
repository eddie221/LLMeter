import { Alert, Button, Card, CloseButton, CopyButton, Group, Modal, Portal, Select, Stack, Text, TextInput, Title } from '@mantine/core';
import { useEffect, useState } from 'react';
import { Bi } from './Bi';
import type React from 'react';
import { shownNumberOptions } from '../constants';

function TablePager({ page, totalPages, onPageChange }: { page: number; totalPages: number; onPageChange: (page: number) => void }) {
  return (
    <Group justify="end" gap="sm" className="tablePager">
      <Button size="xs" variant="light" disabled={page <= 0} onClick={() => onPageChange(page - 1)}>Previous</Button>
      <Text size="sm" c="dimmed">Page {page + 1} / {totalPages}</Text>
      <Button size="xs" variant="light" disabled={page >= totalPages - 1} onClick={() => onPageChange(page + 1)}>Next</Button>
    </Group>
  );
}

type TableControlsProps = {
  shown: string;
  onShownChange: (value: string) => void;
  page: number;
  totalPages: number;
  onPageChange: (page: number) => void;
  /** Pass with onSearchChange to show a search box. */
  search?: string;
  onSearchChange?: (value: string) => void;
  searchPlaceholder?: string;
  /** Row counts; when both are given and differ, "x of y" is shown next to the pager. */
  total?: number;
  matched?: number;
  children?: React.ReactNode;
};

export function TableControls({ shown, onShownChange, page, totalPages, onPageChange, search, onSearchChange, searchPlaceholder = 'Search', total, matched, children }: TableControlsProps) {
  const filtered = total !== undefined && matched !== undefined && matched !== total;
  return (
    <Group align="end" gap="sm" className="tableControls">
      {children}
      {onSearchChange ? (
        <TextInput
          label="Search"
          size="xs"
          w={200}
          className="tableSearch"
          placeholder={searchPlaceholder}
          value={search ?? ''}
          onChange={(event) => onSearchChange(event.currentTarget.value)}
          rightSection={search ? <CloseButton size="sm" aria-label="Clear search" onClick={() => onSearchChange('')} /> : null}
        />
      ) : null}
      <Select label="Rows" size="xs" w={96} data={shownNumberOptions} value={shown} onChange={(value) => onShownChange(value ?? '25')} />
      {filtered ? <Text size="xs" c="dimmed" className="tableMatchCount">{matched} of {total}</Text> : null}
      <TablePager page={page} totalPages={totalPages} onPageChange={onPageChange} />
    </Group>
  );
}

/** Shown under a table when a search matches nothing. */
export function NoMatches({ search }: { search: string }) {
  return <Text size="sm" c="dimmed" ta="center" py="md">No rows match “{search.trim()}”.</Text>;
}

export function Header({ title, subtitle, onRefresh }: { title: string; subtitle: string; onRefresh?: () => void }) {
  return (
    <Group justify="space-between" align="end" className="pageHeader">
      <div>
        <Title>{title}</Title>
        <Text c="dimmed">{subtitle}</Text>
      </div>
      {onRefresh ? <Button variant="light" onClick={onRefresh}>Refresh</Button> : null}
    </Group>
  );
}

export function EmptyState({ title, description, compact = false }: { title: string; description: string; compact?: boolean }) {
  return (
    <Card withBorder className={compact ? 'emptyState compact' : 'emptyState'}>
      <Stack gap={4}>
        <Text fw={900}>{title}</Text>
        <Text c="dimmed" size="sm">{description}</Text>
      </Stack>
    </Card>
  );
}

export function LoadSettingsSection({ title, open, onToggle, children }: { title: string; open: boolean; onToggle: () => void; children: React.ReactNode }) {
  return (
    <div className="loadSettingsSection">
      <button type="button" className="loadSettingsSectionHeader" onClick={onToggle}>
        <Text className="loadSettingsSectionTitle">{title}</Text>
        <span className={open ? 'sectionChevron open' : 'sectionChevron'}>⌄</span>
      </button>
      {open ? <Stack gap="md" className="loadSettingsSectionBody">{children}</Stack> : null}
    </div>
  );
}

function noticeTone(message: string): 'success' | 'error' | 'info' {
  const lower = message.toLowerCase();
  if (/(deleted|downloaded|imported|saved|created|updated|loaded|ejected|started|stopped|copied)/.test(lower)) return 'success';
  if (/(error|failed|unable|invalid|refusing|denied|required|missing|unknown|not found|must|only|conflict|already in use)/.test(lower)) return 'error';
  return 'info';
}

export function StatusCard({ message }: { message: string }) {
  return <Card withBorder className={`noticeCard ${noticeTone(message)}`}><Text>{message}</Text></Card>;
}

export function StatusToast({ message, onClose }: { message: string; onClose: () => void }) {
  useEffect(() => {
    const timer = window.setTimeout(onClose, 5000);
    return () => window.clearTimeout(timer);
  }, [message, onClose]);

  return (
    <Portal>
      <Card withBorder className={`noticeCard statusToast ${noticeTone(message)}`}>
        <Text role="status" aria-live="polite" className="statusToastMessage">{message}</Text>
        <CloseButton aria-label="Close notification" onClick={onClose} className="statusToastClose" />
      </Card>
    </Portal>
  );
}

export function ErrorCard({ message }: { message: string }) {
  return <Card withBorder className="noticeCard error"><Text>{message}</Text></Card>;
}

/**
 * Shows a newly created API key once. The user must close it explicitly
 * (no click-outside / Escape) so the secret is not lost by accident.
 */
export function ApiKeyCreatedModal({ secret, label, owner, onClose }: { secret: string | null; label?: string; owner?: string; onClose: () => void }) {
  const [copiedOnce, setCopiedOnce] = useState(false);
  useEffect(() => { setCopiedOnce(false); }, [secret]);
  return (
    <Modal
      opened={Boolean(secret)}
      onClose={onClose}
      title="API key created"
      centered
      size="lg"
      closeOnClickOutside={false}
      closeOnEscape={false}
      withCloseButton={false}
    >
      <Stack>
        <Alert color="yellow" variant="light" icon={<Bi name="exclamation-triangle" />} title="Copy this key now">
          This is the only time the full key is shown. LLMeter stores only a hash, so if you lose it you will need to create a new key.
        </Alert>
        {label || owner ? (
          <Group gap="lg">
            {label ? <Text size="sm" c="dimmed">Label: <Text span c="white">{label}</Text></Text> : null}
            {owner ? <Text size="sm" c="dimmed">User: <Text span c="white">{owner}</Text></Text> : null}
          </Group>
        ) : null}
        <div>
          <Text size="sm" fw={600} mb={4} id="apiKeySecretLabel">API key</Text>
          <Group gap="sm" wrap="nowrap" align="center">
            <div className="apiKeySecret mono" role="textbox" aria-readonly="true" aria-labelledby="apiKeySecretLabel" tabIndex={0}
              onFocus={(event) => { const range = document.createRange(); range.selectNodeContents(event.currentTarget); const sel = window.getSelection(); sel?.removeAllRanges(); sel?.addRange(range); }}>
              {secret}
            </div>
            <CopyButton value={secret ?? ''} timeout={2000}>
              {({ copied, copy }) => (
                <Button variant={copied ? 'filled' : 'light'} color={copied ? 'green' : 'blue'} leftSection={<Bi name={copied ? 'check-lg' : 'copy'} />} onClick={() => { copy(); setCopiedOnce(true); }}>
                  {copied ? 'Copied' : 'Copy'}
                </Button>
              )}
            </CopyButton>
          </Group>
        </div>
        <Text size="sm" c="dimmed">Send it as <Text span className="mono">Authorization: Bearer &lt;key&gt;</Text> when calling the <Text span className="mono">/v1/</Text> endpoints.</Text>
        <Group justify="end">
          <Button onClick={onClose} variant={copiedOnce ? 'filled' : 'default'}>{copiedOnce ? 'Done' : 'I have saved the key'}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}

/** A small confirm dialog used instead of window.confirm. */
export function ConfirmModal({ opened, title, message, detail, confirmLabel, danger = true, busy = false, onConfirm, onCancel }: {
  opened: boolean;
  title: string;
  message: React.ReactNode;
  detail?: React.ReactNode;
  confirmLabel: string;
  danger?: boolean;
  busy?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <Modal opened={opened} onClose={() => { if (!busy) onCancel(); }} title={title} centered>
      <Stack>
        <Text>{message}</Text>
        {detail ? <Text size="sm" c="dimmed">{detail}</Text> : null}
        <Group justify="end">
          <Button variant="default" disabled={busy} onClick={onCancel} data-autofocus={danger || undefined}>Cancel</Button>
          <Button color={danger ? 'red' : 'blue'} loading={busy} onClick={onConfirm}>{confirmLabel}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}
