import { formatContext, radarAxes, speedRange, TIER_LABEL, type FitEstimate, type ModelStructure, type RadarAxis } from '../lib/modelFit';

// Wider than tall: the side labels need room beside the chart.
const WIDTH = 380;
const HEIGHT = 300;
const CX = WIDTH / 2;
const CY = HEIGHT / 2 + 8;
const RADIUS = 96;

function point(index: number, count: number, value: number) {
  const angle = -Math.PI / 2 + (index * 2 * Math.PI) / count;
  return [CX + Math.cos(angle) * RADIUS * value, CY + Math.sin(angle) * RADIUS * value] as const;
}

function polygon(values: number[]) {
  return values.map((value, i) => point(i, values.length, value).join(',')).join(' ');
}

/**
 * Five-axis fit chart. `axes` is the selected option; `compare`, when given, is drawn
 * behind it as a dashed outline (the recommended option). Unrated axes sit at the centre
 * with a dashed spoke.
 */
export function FitRadar({ axes, compare, tier }: { axes: RadarAxis[]; compare?: RadarAxis[] | null; tier: FitEstimate['tier'] }) {
  const count = axes.length;
  const color = tier === 'good' ? 'var(--green)' : tier === 'tight' ? 'var(--accent)' : tier === 'no' ? 'var(--red)' : 'var(--muted)';
  const values = axes.map(axis => axis.value ?? 0);
  const summary = axes.map(axis => `${axis.label.toLowerCase()} ${axis.detail}`).join(', ');
  return (
    <svg className="fitRadar" viewBox={`0 0 ${WIDTH} ${HEIGHT}`} role="img" aria-label={`Fit on this machine: ${summary}`}>
      {[0.25, 0.5, 0.75, 1].map(ring => (
        <polygon key={ring} points={polygon(Array(count).fill(ring))} className="fitRadarRing" />
      ))}
      {axes.map((axis, i) => {
        const [x, y] = point(i, count, 1);
        return <line key={axis.label} x1={CX} y1={CY} x2={x} y2={y} className={axis.value === null ? 'fitRadarSpoke unrated' : 'fitRadarSpoke'} />;
      })}
      {compare ? <polygon points={polygon(compare.map(axis => axis.value ?? 0))} className="fitRadarCompare" /> : null}
      <polygon points={polygon(values)} className="fitRadarShape" style={{ fill: color, stroke: color }} />
      {values.map((value, i) => {
        const [x, y] = point(i, count, value);
        return <circle key={i} cx={x} cy={y} r={3} style={{ fill: color }} />;
      })}
      {axes.map((axis, i) => {
        const [x, y] = point(i, count, 1.14);
        const anchor = Math.abs(x - CX) < 8 ? 'middle' : x > CX ? 'start' : 'end';
        const dx = 0;
        const top = y < CY - RADIUS * 0.9;
        return (
          <text key={axis.label} x={x + dx} y={top ? y - 22 : y - 4} textAnchor={anchor} className="fitRadarLabel">
            <tspan x={x + dx}>{axis.label}</tspan>
            <tspan x={x + dx} dy={15} className="fitRadarDetail">{axis.detail}</tspan>
          </text>
        );
      })}
    </svg>
  );
}

/** Usable memory split into weights, KV cache, runtime buffers and what is left. */
export function MemoryBar({ fit }: { fit: FitEstimate }) {
  const capacity = Math.max(fit.capacityBytes, fit.totalBytes, 1);
  const parts = [
    { key: 'weights', label: 'Weights', bytes: fit.weightsBytes },
    { key: 'kv', label: `KV ${Math.round(fit.referenceContext / 1024)}K`, bytes: fit.kvBytes },
    { key: 'runtime', label: 'Runtime', bytes: fit.overheadBytes },
  ];
  const free = Math.max(0, fit.capacityBytes - fit.totalBytes);
  const gb = (bytes: number) => `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  return (
    <div className="fitMemory">
      <div className="fitMemoryBar" role="img" aria-label={`${gb(fit.totalBytes)} needed of ${gb(fit.capacityBytes)} usable`}>
        {parts.map(part => <span key={part.key} className={`fitMemorySeg ${part.key}`} style={{ width: `${(part.bytes / capacity) * 100}%` }} />)}
        {fit.totalBytes > fit.capacityBytes ? <span className="fitMemoryOver" style={{ left: `${(fit.capacityBytes / capacity) * 100}%` }} /> : null}
      </div>
      <div className="fitMemoryLegend">
        {parts.map(part => <span key={part.key}><i className={`fitMemoryDot ${part.key}`} />{part.label} {gb(part.bytes)}</span>)}
        <span><i className="fitMemoryDot free" />Free {gb(free)}</span>
      </div>
    </div>
  );
}

const TIER_CLASS: Record<FitEstimate['tier'], string> = { good: 'good', tight: 'tight', no: 'no', unknown: 'unknown' };

/** A small coloured fit label: Runs well / Tight fit / Won't run / Unknown. */
export function FitBadge({ fit, compact = false }: { fit: FitEstimate | null | undefined; compact?: boolean }) {
  const tier = fit?.tier ?? 'unknown';
  const label = TIER_LABEL[tier];
  return (
    <span className={`fitBadge ${TIER_CLASS[tier]}${compact ? ' compact' : ''}`} title={fit?.reason || label}>
      <i className={`bi bi-${tier === 'good' ? 'check-circle-fill' : tier === 'tight' ? 'exclamation-triangle-fill' : tier === 'no' ? 'x-circle-fill' : 'question-circle'}`} aria-hidden="true" />
      {compact ? null : label}
    </span>
  );
}

/** The fit card at the top of a Hugging Face model's details: radar, memory and the key numbers. */
export function FitPanel({ fit, structure, recommended, loading, optionLabel, recommendedLabel }: {
  fit: FitEstimate;
  structure: ModelStructure | null;
  recommended: FitEstimate | null;
  loading: boolean;
  optionLabel: string;
  recommendedLabel: string | null;
}) {
  const axes = radarAxes(fit, structure);
  const compare = recommended && recommended !== fit ? radarAxes(recommended, structure) : null;
  return (
    <div className="fitPanel">
      <div className="fitPanelHead">
        <div>
          <div className="fitPanelEyebrow">On this computer</div>
          <div className="fitPanelTitle">{optionLabel}</div>
        </div>
        <FitBadge fit={fit} />
      </div>
      <div className="fitPanelBody">
        <FitRadar axes={axes} compare={compare} tier={fit.tier} />
        <div className="fitPanelStats">
          <p className="fitPanelReason">{loading ? 'Reading the model structure…' : fit.reason}</p>
          <dl className="fitStatGrid">
            <div><dt>Speed</dt><dd>{fit.tier === 'no' ? '—' : speedRange(fit)}</dd></div>
            <div><dt>Max context</dt><dd>{fit.maxContext ? formatContext(fit.maxContext) : '—'}{fit.contextLimit ? <small> / {formatContext(fit.contextLimit)}</small> : null}</dd></div>
            <div><dt>Runtime</dt><dd>{fit.backend === 'mlx' ? 'mlx-lm' : 'llama.cpp'}</dd></div>
            <div><dt>Architecture</dt><dd>{structure ? `${structure.architecture}${structure.expertCount ? ` · MoE ${structure.expertUsed ?? '?'}/${structure.expertCount}` : ''}` : loading ? '…' : 'Unknown'}</dd></div>
          </dl>
          {fit.weightsBytes ? <MemoryBar fit={fit} /> : null}
          <p className="fitPanelNote">
            {fit.calibrated ? 'Speed calibrated from your requests on this machine.' : 'Rough speed estimate; it calibrates as you use models here.'}
            {compare && recommendedLabel ? <> Dashed outline: recommended {recommendedLabel}.</> : null}
            {fit.backend === 'mlx' ? ' MLX grows its KV cache while generating, so long chats need the memory shown for their length.' : ''}
          </p>
        </div>
      </div>
    </div>
  );
}
