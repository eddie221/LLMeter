import { Button, Card, CloseButton, CopyButton, Group, Modal, Portal, Select, Stack, Text, TextInput, Title } from '@mantine/core';
import { useEffect, useState } from 'react';
import { Bi } from './Bi';
import type React from 'react';
import { shownNumberOptions } from '../constants';
import { invoke, isWeb, serverUrl } from '../lib/backend';
import type { TableFilterControl } from '../hooks/useTableState';

function TablePager({ page, totalPages, onPageChange }: { page: number; totalPages: number; onPageChange: (page: number) => void }) {
  return (
    <Group justify="end" gap="sm" wrap="nowrap" className="tablePager">
      <Button size="xs" variant="light" disabled={page <= 0} onClick={() => onPageChange(page - 1)} leftSection={<Bi name="chevron-left" />}>Previous</Button>
      <Text size="sm" c="dimmed" aria-live="polite">Page {page + 1} / {totalPages}</Text>
      <Button size="xs" variant="light" disabled={page >= totalPages - 1} onClick={() => onPageChange(page + 1)} rightSection={<Bi name="chevron-right" />}>Next</Button>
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
  /** Pick-one column filters, drawn before the search box. */
  filters?: TableFilterControl[];
  onFilterChange?: (key: string, value: string | null) => void;
  /** Shown as a "Clear" button while a filter or search is active. */
  onClearFilters?: () => void;
  /** Row counts; when both are given and differ, "x of y" is shown next to the pager. */
  total?: number;
  matched?: number;
  children?: React.ReactNode;
};

/**
 * Filters, search, rows-per-page and Previous / Next for a table.
 * Every table shows the pager, even with one page, so the controls look the same everywhere.
 */
export function TableControls({ shown, onShownChange, page, totalPages, onPageChange, search, onSearchChange, searchPlaceholder = 'Search', filters, onFilterChange, onClearFilters, total, matched, children }: TableControlsProps) {
  const filtered = total !== undefined && matched !== undefined && matched !== total;
  return (
    <Group align="end" gap="sm" className="tableControls">
      {children}
      {filters && onFilterChange ? filters.map(filter => (
        <Select
          key={filter.key}
          label={filter.label}
          size="xs"
          w={140}
          className="tableFilter"
          placeholder={filter.allLabel}
          clearable
          searchable={filter.options.length > 8}
          nothingFoundMessage="No matches"
          data={filter.options}
          value={filter.value}
          onChange={(value) => onFilterChange(filter.key, value)}
          comboboxProps={{ withinPortal: true }}
        />
      )) : null}
      {onSearchChange ? (
        <TextInput
          label="Search"
          size="xs"
          w={200}
          className="tableSearch"
          placeholder={searchPlaceholder}
          leftSection={<Bi name="search" />}
          value={search ?? ''}
          onChange={(event) => onSearchChange(event.currentTarget.value)}
          rightSection={search ? <CloseButton size="sm" aria-label="Clear search" onClick={() => onSearchChange('')} /> : null}
        />
      ) : null}
      {onClearFilters ? <Button size="xs" variant="subtle" onClick={onClearFilters} leftSection={<Bi name="x-lg" />}>Clear</Button> : null}
      <Select label="Rows" size="xs" w={80} data={shownNumberOptions} value={shown} allowDeselect={false} onChange={(value) => onShownChange(value ?? '25')} />
      {filtered ? <Text size="xs" c="dimmed" className="tableMatchCount">{matched} of {total}</Text> : null}
      <TablePager page={page} totalPages={totalPages} onPageChange={onPageChange} />
    </Group>
  );
}

/** Shown under a table when a search or filter matches nothing. */
export function NoMatches({ search, filtered = false }: { search: string; filtered?: boolean }) {
  const query = search.trim();
  if (query && filtered) return <Text size="sm" c="dimmed" ta="center" py="md">No rows match “{query}” with these filters.</Text>;
  if (query) return <Text size="sm" c="dimmed" ta="center" py="md">No rows match “{query}”.</Text>;
  return <Text size="sm" c="dimmed" ta="center" py="md">No rows match these filters.</Text>;
}

export function Header({ title, subtitle, onRefresh, actions }: { title: string; subtitle: string; onRefresh?: () => void; actions?: React.ReactNode }) {
  return (
    <Group justify="space-between" align="end" className="pageHeader">
      <div>
        <Title>{title}</Title>
        <Text c="dimmed">{subtitle}</Text>
      </div>
      {onRefresh || actions ? (
        <Group gap="sm">
          {actions}
          {onRefresh ? <Button variant="default" onClick={onRefresh} leftSection={<Bi name="arrow-clockwise" />}>Refresh</Button> : null}
        </Group>
      ) : null}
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

export type SegmentOption<T extends string> = { value: T; label: string };

// Joined buttons for picking one option (time range, whose requests). Clicking the
// active option still calls onSelect, so "Custom" can reopen its date dialog.
export function Segmented<T extends string>({ label, options, value, onSelect }: { label: string; options: SegmentOption<T>[]; value: T; onSelect: (value: T) => void }) {
  return (
    <div className="segmented" role="group" aria-label={label}>
      {options.map(option => (
        <button
          key={option.value}
          type="button"
          className={option.value === value ? 'active' : undefined}
          aria-pressed={option.value === value}
          onClick={() => onSelect(option.value)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

/**
 * Shows a newly created API key once. The user must close it explicitly
 * (no click-outside / Escape) so the secret is not lost by accident.
 */
export function ApiKeyCreatedModal({ secret, label, owner, onClose }: { secret: string | null; label?: string; owner?: string; onClose: () => void }) {
  const [copiedOnce, setCopiedOnce] = useState(false);
  const [baseUrl, setBaseUrl] = useState<string | null>(null);
  useEffect(() => { setCopiedOnce(false); }, [secret]);
  useEffect(() => {
    if (!secret) return;
    if (isWeb) { setBaseUrl(window.location.origin); return; }
    invoke<{ host: string; port: number }>('get_public_server_status')
      .then((status) => setBaseUrl(serverUrl(status.host, status.port)))
      .catch(() => setBaseUrl(null));
  }, [secret]);
  const shortKey = secret && secret.length > 16 ? `${secret.slice(0, 8)}…${secret.slice(-4)}` : '<key>';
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
        <div className="keyWarning" role="note">
          <Bi name="exclamation-triangle" />
          <span>Copy it now. LLMeter keeps only a hash, so this is the only time the full key is shown. A lost key can be replaced, not recovered.</span>
        </div>
        <div className="keyWell well">
          <Group justify="space-between" align="center" mb={8} wrap="nowrap">
            <Text className="lbl" id="apiKeySecretLabel">{[label, owner].filter(Boolean).join(' · ') || 'API key'}</Text>
            <CopyButton value={secret ?? ''} timeout={2000}>
              {({ copied, copy }) => (
                <Button size="xs" color={copied ? 'green' : undefined} leftSection={<Bi name={copied ? 'check-lg' : 'copy'} />} onClick={() => { copy(); setCopiedOnce(true); }}>
                  {copied ? 'Copied' : 'Copy key'}
                </Button>
              )}
            </CopyButton>
          </Group>
          <div className="apiKeySecret mono" role="textbox" aria-readonly="true" aria-labelledby="apiKeySecretLabel" tabIndex={0}
            onFocus={(event) => { const range = document.createRange(); range.selectNodeContents(event.currentTarget); const sel = window.getSelection(); sel?.removeAllRanges(); sel?.addRange(range); }}>
            {secret}
          </div>
        </div>
        <div>
          <Text className="lbl" mb={8}>Try it</Text>
          <pre className="codeSample well">{`curl ${baseUrl ?? 'http://127.0.0.1:1234'}/v1/models \
  -H "Authorization: Bearer ${shortKey}"`}</pre>
        </div>
        <Group justify="space-between" className="modalFooter">
          <Text size="sm" c="dimmed">You can revoke it any time.</Text>
          <Button onClick={onClose} variant={copiedOnce ? 'filled' : 'default'}>{copiedOnce ? 'Done' : 'I saved the key'}</Button>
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
