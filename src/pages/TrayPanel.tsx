import { useCallback, useEffect, useState } from 'react';

import { invoke, listen } from '../lib/backend';
import type { ModelLoadSettings, QueueModelSummary, TrayModel, TraySnapshot } from '../types';

/** The menu bar / tray popover: server, loaded models with their settings, and the queue. */
export function TrayPanel() {
  const [snapshot, setSnapshot] = useState<TraySnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      setSnapshot(await invoke<TraySnapshot>('tray_snapshot'));
      setError(null);
    } catch (err) {
      setError(String(err));
    }
  }, []);

  useEffect(() => {
    void refresh();
    const id = setInterval(() => { void refresh(); }, 2000);
    const unlisten = listen('tray-panel-shown', () => { void refresh(); });
    const onKey = (event: KeyboardEvent) => { if (event.key === 'Escape') void invoke('tray_hide'); };
    window.addEventListener('keydown', onKey);
    return () => {
      clearInterval(id);
      void unlisten.then((off) => off());
      window.removeEventListener('keydown', onKey);
    };
  }, [refresh]);

  const server = snapshot?.server;
  const running = server?.status.state === 'running';

  return (
    <div className="trayPanel">
      <header className="trayHeader">
        <span className="navBrandText"><span className="brandDial" aria-hidden="true" />LLMeter</span>
        <span className="trayServerState">
          <span className={running ? 'statusDot' : 'statusDot statusDot--red'} aria-hidden="true" />
          {server ? (running ? 'Running' : 'Stopped') : '...'}
        </span>
      </header>

      <div className="trayBody">
        {error ? <p className="trayError" role="alert">{error}</p> : null}

        <section className="traySection" aria-labelledby="tray-server">
          <h2 id="tray-server" className="trayLabel lbl">Server</h2>
          {server ? (
            <dl className="trayRows">
              <Row label="Address" value={<span className="mono">{server.status.host}:{server.status.port}</span>} />
              <Row label="Remote access" value={<Flag on={server.remote_access} onText="On" offText="Local only" />} />
              <Row label="API key" value={<Flag on={server.require_api_key} onText="Required" offText="Not required" warnOff />} />
              <Row label="Parallel requests" value={`${server.max_concurrency} per model`} />
              <Row
                label="Queue limit"
                value={`${server.max_queue_length ?? 'No limit'} waiting · ${server.queue_timeout_secs ? formatDuration(server.queue_timeout_secs) : 'no'} timeout`}
              />
              {server.status.error ? <Row label="Error" value={<span className="trayErrorText">{server.status.error}</span>} /> : null}
            </dl>
          ) : <p className="trayEmpty">Loading...</p>}
        </section>

        <section className="traySection" aria-labelledby="tray-models">
          <h2 id="tray-models" className="trayLabel lbl">Models{snapshot ? ` · ${snapshot.models.filter((m) => m.loaded).length} loaded` : ''}</h2>
          {snapshot && snapshot.models.length === 0 ? <p className="trayEmpty">No model loaded.</p> : null}
          {snapshot?.models.map((model) => (
            <ModelCard key={model.name} model={model} queue={snapshot.queue.find((q) => q.model === model.name)} />
          ))}
        </section>

        <section className="traySection" aria-labelledby="tray-queue">
          <h2 id="tray-queue" className="trayLabel lbl">Queue</h2>
          {snapshot ? <QueueSummary queue={snapshot.queue} /> : null}
        </section>
      </div>

      <footer className="trayFooter">
        <button type="button" className="trayButton trayButton--primary" onClick={() => void invoke('tray_open_main')}>
          <i className="bi bi-window" aria-hidden="true" /> Open LLMeter
        </button>
        <button type="button" className="trayButton" onClick={() => void invoke('tray_quit')}>
          <i className="bi bi-power" aria-hidden="true" /> Quit
        </button>
      </footer>
    </div>
  );
}

function Row({ label, value }: { label: string; value: React.ReactNode }) {
  return (
    <div className="trayRow">
      <dt>{label}</dt>
      <dd>{value}</dd>
    </div>
  );
}

function Flag({ on, onText, offText, warnOff }: { on: boolean; onText: string; offText: string; warnOff?: boolean }) {
  const tone = on ? 'trayFlag--on' : warnOff ? 'trayFlag--warn' : 'trayFlag--off';
  return <span className={`trayFlag ${tone}`}>{on ? onText : offText}</span>;
}

function ModelCard({ model, queue }: { model: TrayModel; queue?: QueueModelSummary }) {
  const state = model.error && !model.loaded ? 'Error' : model.loading ? 'Loading' : model.busy ? 'Busy' : 'Ready';
  const tone = state === 'Error' ? 'trayFlag--warn' : state === 'Ready' ? 'trayFlag--on' : 'trayFlag--busy';
  const settings = describeSettings(model.load_settings, model.draft_model_name);
  return (
    <article className="trayModel">
      <div className="trayModelHead">
        <span className="trayModelName" title={model.name}>{model.name}</span>
        <span className={`trayFlag ${tone}`}>{state}</span>
      </div>
      <div className="trayModelMeta">
        {[
          model.model_type?.toUpperCase(),
          model.vision ? 'Vision' : null,
          model.context_length ? `ctx ${formatTokens(model.context_length)}` : null,
          model.n_threads ? `${model.n_threads} threads` : null,
          model.port ? `port ${model.port}` : null,
          queue ? `${queue.running}/${queue.slots || 1} running · ${queue.queued} queued` : null,
        ].filter(Boolean).join(' · ')}
      </div>
      {settings.length > 0 ? (
        <ul className="trayChips" aria-label="Load settings">
          {settings.map((s) => <li key={s}>{s}</li>)}
        </ul>
      ) : null}
      {model.error ? <p className="trayErrorText">{model.error}</p> : null}
    </article>
  );
}

function QueueSummary({ queue }: { queue: QueueModelSummary[] }) {
  const running = queue.reduce((n, q) => n + q.running, 0);
  const queued = queue.reduce((n, q) => n + q.queued, 0);
  if (queue.length === 0) return <p className="trayEmpty">Idle. No requests running or waiting.</p>;
  return (
    <>
      <div className="trayQueueTotals">
        <span><strong>{running}</strong> running</span>
        <span><strong>{queued}</strong> waiting</span>
      </div>
      <dl className="trayRows">
        {queue.map((q) => (
          <Row key={q.model} label={q.model} value={`${q.running}/${q.slots || 1} running · ${q.queued} waiting`} />
        ))}
      </dl>
    </>
  );
}

function describeSettings(s: ModelLoadSettings | null, draftName: string | null): string[] {
  if (!s) return [];
  const out = [`temp ${s.temperature}`];
  if (s.limit_response_length && s.max_tokens) out.push(`max ${formatTokens(s.max_tokens)} tokens`);
  if (s.top_k) out.push(`top-k ${s.top_k}`);
  if (s.top_p_enabled && s.top_p != null) out.push(`top-p ${s.top_p}`);
  if (s.min_p_enabled && s.min_p != null) out.push(`min-p ${s.min_p}`);
  if (s.repeat_penalty_enabled && s.repeat_penalty != null) out.push(`repeat ${s.repeat_penalty}`);
  if (s.reasoning_effort) out.push(`reasoning ${s.reasoning_effort}`);
  if (s.flash_attention && s.flash_attention !== 'auto') out.push(`flash attn ${s.flash_attention}`);
  if (s.cache_reuse) out.push(`cache reuse ${s.cache_reuse}`);
  if (s.cache_type_k || s.cache_type_v) out.push(`KV ${s.cache_type_k ?? 'f16'}/${s.cache_type_v ?? 'f16'}`);
  if (s.kv_bits) out.push(`KV ${s.kv_bits}-bit`);
  if (s.sleep_idle_secs) out.push(`sleep ${formatDuration(s.sleep_idle_secs)}`);
  if (s.ple_on_ssd) out.push('n-gram table on SSD');
  if (s.parallel) out.push(`${s.parallel} parallel`);
  if (s.compact_percent) out.push(`compact ${s.compact_percent}%`);
  if (draftName) out.push(`draft ${draftName}`);
  if (s.cache_ttl_secs) out.push(`cache TTL ${formatDuration(s.cache_ttl_secs)}`);
  if (s.lifetime_secs) out.push(`auto-eject ${formatDuration(s.lifetime_secs)}`);
  if (s.enable_embeddings) out.push('embeddings');
  return out;
}

function formatTokens(n: number) {
  return n >= 1024 && n % 1024 === 0 ? `${n / 1024}k` : n.toLocaleString();
}

function formatDuration(secs: number) {
  if (secs % 3600 === 0) return `${secs / 3600}h`;
  if (secs % 60 === 0) return `${secs / 60}m`;
  return `${secs}s`;
}
