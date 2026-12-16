import { Button, Card, CloseButton, Group, Portal, Select, Stack, Text, TextInput, Title } from '@mantine/core';
import { useEffect } from 'react';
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
