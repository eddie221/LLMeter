import { ActionIcon, Group, Portal, Progress, Text, TextInput } from '@mantine/core';
import { useEffect, useRef, useState } from 'react';

import type { DownloadJob, Page } from '../types';
import { formatBytes } from '../lib/format';
import { Bi } from './Bi';

export const isActiveDownload = (job: DownloadJob) => job.status === 'queued' || job.status === 'downloading' || job.status === 'converting';
export const downloadPercent = (job: DownloadJob) => job.total_bytes ? Math.min(100, (job.downloaded_bytes / job.total_bytes) * 100) : null;

const DOWNLOAD_ICONS: Record<DownloadJob['status'], [icon: string, color: string]> = {
  queued: ['hourglass-split', 'var(--muted)'],
  downloading: ['cloud-arrow-down', '#60a5fa'],
  converting: ['cloud-arrow-down', '#60a5fa'],
  done: ['check-circle-fill', '#4ade80'],
  failed: ['x-circle-fill', '#f87171'],
  cancelled: ['slash-circle', '#6b7280'],
};

/** Jobs that finished or failed since the user last looked at the downloads. */
function useUnseenResults(downloads: DownloadJob[]) {
  const [unseen, setUnseen] = useState<number[]>([]);
  // Only jobs seen running count, so results from before the app opened are not news.
  const running = useRef(new Set<number>());
  useEffect(() => {
    const ended = downloads.filter(job => !isActiveDownload(job) && running.current.has(job.id));
    running.current = new Set(downloads.filter(isActiveDownload).map(job => job.id));
    const news = ended.filter(job => job.status !== 'cancelled').map(job => job.id);
    if (news.length) setUnseen(old => [...old, ...news]);
  }, [downloads]);
  return { results: downloads.filter(job => unseen.includes(job.id)), markSeen: () => setUnseen([]) };
}

/** Distance from the window's bottom edge; in Chat the dock stays above the message box, whatever its height. */
function useDockBottom(page: Page) {
  const [bottom, setBottom] = useState(28);
  useEffect(() => {
    const composer = page === 'chat' ? document.querySelector('.appChatComposer') : null;
    if (!composer) { setBottom(28); return; }
    const observer = new ResizeObserver(() => setBottom(window.innerHeight - composer.getBoundingClientRect().top + 12));
    observer.observe(composer);
    return () => observer.disconnect();
  }, [page]);
  return bottom;
}

/**
 * Download progress in the bottom right corner of every page; a click opens the whole queue.
 * It is rendered in a portal because the Models page that owns the queue is hidden on other pages.
 */
export function DownloadsDock({ downloads, page, onCancel, onClear, onOpenFolder }: { downloads: DownloadJob[]; page: Page; onCancel: (id: number) => Promise<void>; onClear: () => Promise<void>; onOpenFolder: () => Promise<void> }) {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState('');
  const [error, setError] = useState<string | null>(null);
  const { results, markSeen } = useUnseenResults(downloads);
  const bottom = useDockBottom(page);
  const run = (action: () => Promise<void>) => { setError(null); action().catch(err => setError(String(err))); };
  const close = () => { setOpen(false); setError(null); markSeen(); };

  const active = downloads.filter(isActiveDownload);
  const style = { '--downloads-bottom': `${bottom}px` } as React.CSSProperties;

  if (!open) {
    const current = active.find(job => job.status !== 'queued') ?? active[0] ?? results[results.length - 1];
    // With nothing running and nothing new, only the Models page keeps the button to the list.
    if (!current && (page !== 'models' || downloads.length === 0)) return null;
    return (
      <Portal>
        <div className="downloadsFloat" style={style}>
          <button type="button" className="downloadsFloatBtn" onClick={() => setOpen(true)} title="Show downloads" aria-label={current ? `Show downloads: ${current.label}` : 'Show downloads'}>
            {current ? <DownloadSummary job={current} others={active.length ? active.length - 1 : results.length - 1} /> : <Bi name="cloud-arrow-down" />}
          </button>
          {current && !active.length ? (
            <button type="button" className="downloadsFloatClose" onClick={markSeen} title="Dismiss" aria-label="Dismiss download notification"><Bi name="x-lg" /></button>
          ) : null}
        </div>
      </Portal>
    );
  }

  const shown = downloads.filter(job => !filter || job.label.toLowerCase().includes(filter.toLowerCase()));
  const running = shown.filter(job => isActiveDownload(job) && job.status !== 'queued');
  const queued = shown.filter(job => job.status === 'queued');
  const completed = shown.filter(job => !isActiveDownload(job)).reverse();
  return (
    <Portal>
      <div className="downloadsPanel" style={style}>
        <div className="downloadsPanelHeader">
          <Text fw={700} size="sm">Downloads</Text>
          <Group gap="xs">
            <ActionIcon variant="subtle" size="md" title="Close" aria-label="Close downloads" onClick={close}><Bi name="x-lg" /></ActionIcon>
          </Group>
        </div>
        <div className="downloadsPanelFilter">
          <TextInput
            size="xs"
            placeholder="Filter downloads..."
            value={filter}
            onChange={e => setFilter(e.currentTarget.value)}
            rightSection={filter ? <ActionIcon variant="subtle" size="sm" aria-label="Clear filter" onClick={() => setFilter('')}><Bi name="x" /></ActionIcon> : null}
          />
          {error ? <Text size="xs" c="red" mt={6} role="alert" style={{ overflowWrap: 'anywhere' }}>{error}</Text> : null}
        </div>
        <div className="downloadsPanelList">
          {shown.length === 0 ? (
            <div className="downloadsPanelEmpty">
              <i className="bi bi-cloud-arrow-down" style={{ fontSize: 28, opacity: 0.3 }} />
              <Text size="sm" c="dimmed">No downloads yet</Text>
            </div>
          ) : null}
          {running.length > 0 && <div className="downloadsPanelSection">Downloading</div>}
          {running.map(job => <DownloadItem key={job.id} job={job} onCancel={job.status === 'downloading' ? () => run(() => onCancel(job.id)) : undefined} />)}
          {queued.length > 0 && <div className="downloadsPanelSection">Waiting ({queued.length})</div>}
          {queued.map(job => <DownloadItem key={job.id} job={job} onCancel={() => run(() => onCancel(job.id))} />)}
          {completed.length > 0 && (
            <div className="downloadsPanelSection">
              <span>Completed</span>
              <button type="button" className="downloadsClearBtn" onClick={() => run(onClear)}>Clear</button>
            </div>
          )}
          {completed.map(job => <DownloadItem key={job.id} job={job} />)}
        </div>
        <button type="button" className="downloadsPanelFooter" onClick={() => { onOpenFolder().catch(() => {}); }}>
          Open model folder <Bi name="arrow-up-right" />
        </button>
      </div>
    </Portal>
  );
}

/** One job in a few words: its name, how far it is, and how many more there are. */
function DownloadSummary({ job, others }: { job: DownloadJob; others: number }) {
  const [icon, color] = DOWNLOAD_ICONS[job.status];
  const percent = downloadPercent(job);
  const status = job.status === 'downloading' ? (percent === null ? formatBytes(job.downloaded_bytes) : `${Math.floor(percent)}% · ${formatBytes(job.downloaded_bytes)} / ${formatBytes(job.total_bytes ?? 0)}`)
    : job.status === 'converting' ? 'Converting to GGUF'
    : job.status === 'queued' ? 'Waiting'
    : job.status === 'done' ? 'Downloaded' : 'Download failed';
  return <>
    <i className={`bi bi-${icon}`} style={{ color }} aria-hidden="true" />
    <span className="downloadsFloatText">
      <span className="downloadsFloatName" title={`${job.repo} · ${job.label}`}>{job.label}</span>
      {job.status === 'downloading' || job.status === 'converting' ? <Progress value={(job.status === 'downloading' ? percent : null) ?? 100} size="xs" color="amber" animated={job.status === 'converting' || percent === null} aria-label={`Download of ${job.label}`} /> : null}
      {/* Announce only the end, not every percent. */}
      <span className="downloadsFloatStatus" role={isActiveDownload(job) ? undefined : 'status'}><span>{status}</span>{others > 0 ? <span>+{others} more</span> : null}</span>
    </span>
  </>;
}

function DownloadItem({ job, onCancel }: { job: DownloadJob; onCancel?: () => void }) {
  const [icon, color] = DOWNLOAD_ICONS[job.status];
  const size = job.total_bytes ? formatBytes(job.total_bytes) : null;
  return (
    <div className="downloadItem">
      <div className="downloadItemIcon"><i className={`bi bi-${icon}`} style={{ color, fontSize: 18 }} /></div>
      <div className="downloadItemBody">
        <Text size="xs" fw={600} truncate title={`${job.repo} · ${job.label}`}>{job.label}</Text>
        {job.status === 'downloading' ? <>
          <Text size="xs" c="dimmed">{formatBytes(job.downloaded_bytes)}{size ? ` / ${size}` : ''}</Text>
          <Progress value={downloadPercent(job) ?? 100} size="xs" color="amber" animated={!size} striped={!size} mt={3} aria-label={`Download of ${job.label}`} />
        </> : (
          <Text size="xs" c="dimmed">{job.status === 'done' ? size ?? 'Done' : job.status === 'queued' ? `Waiting${size ? ` · ${size}` : ''}` : job.status === 'converting' ? 'Converting to GGUF' : job.status === 'cancelled' ? 'Cancelled' : 'Failed'}</Text>
        )}
        {job.error ? <Text size="xs" c={job.status === 'done' ? 'yellow' : 'red'} style={{ overflowWrap: 'anywhere' }}>{job.error}</Text> : null}
      </div>
      {onCancel ? (
        <button type="button" className="downloadItemCancel" onClick={onCancel} title={job.status === 'queued' ? 'Remove from the queue' : 'Cancel download'} aria-label={`${job.status === 'queued' ? 'Remove from the queue' : 'Cancel download'}: ${job.label}`}>
          <Bi name="x-lg" />
        </button>
      ) : null}
    </div>
  );
}
