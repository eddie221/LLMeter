import { invoke, isWeb } from '../lib/backend';
import {
  Badge,
  Button,
  Card,
  Group,
  Modal,
  Select,
  SimpleGrid,
  Stack,
  Table,
  Text,
  Title,
} from '@mantine/core';
import React, { useEffect, useMemo, useState } from 'react';

import type {
  CostSummary,
  ModelCost,
  DashboardScope,
  DashboardSummary,
  ModelDailyUsagePoint,
  QueueModelSummary,
  QueueSnapshot,
  SettingsRecord,
  TimeRange,
  TokenUsagePoint,
  UserAccount,
  UserUsage,
} from '../types';
import { modelChartColors, timeRangeOptions } from '../constants';
import { Header, ErrorCard, NoMatches, Segmented, TableControls } from '../components/common';
import { Bi } from '../components/Bi';
import { useTableState } from '../hooks/useTableState';
import { CurrentUsageCard } from '../components/CurrentUsage';
import { UsageDetailModal } from './UsageDetail';
import type { UsageDetailFocus } from './UsageDetail';
import { InferenceParamsPanel } from '../components/InferenceParams';
import { useAsyncData } from '../hooks/useAsyncData';
import { PHONE_WIDTH, useIsCompact } from '../hooks/useIsCompact';
import {
  addLocalDays,
  csvRow,
  dateKey,
  downloadTextFile,
  fillDailyUsageRange,
  formatCompact,
  formatCost,
  formatCostAxis,
  getTimeWindow,
  rangeLabel,
  shortDate,
  startOfLocalDay,
} from '../lib/format';
import type { InferenceParams } from '../types';

export function MetricSparkline({ values, tone }: { values: number[]; tone: string }) {
  const width = 260;
  const height = 58;
  const pad = 10;
  const safeValues = values.length > 0 ? values : [0];
  const maxValue = Math.max(1, ...safeValues);
  const xFor = (index: number) => pad + (safeValues.length <= 1 ? width - pad * 2 : (index / (safeValues.length - 1)) * (width - pad * 2));
  const yFor = (value: number) => height - pad - (value / maxValue) * (height - pad * 2);
  const path = safeValues.length === 1
    ? `M ${pad} ${yFor(safeValues[0])} L ${width - pad} ${yFor(safeValues[0])}`
    : safeValues.map((value, index) => `${index === 0 ? 'M' : 'L'} ${xFor(index)} ${yFor(value)}`).join(' ');
  const lastX = xFor(safeValues.length - 1);
  const lastY = yFor(safeValues[safeValues.length - 1]);
  return <svg className="metricSparkline" viewBox={`0 0 ${width} ${height}`} aria-hidden="true"><path d={path} className={`metricSparklinePath spark-${tone}`} /><circle cx={lastX} cy={lastY} r="5" className={`metricSparklinePoint spark-${tone}`} /></svg>;
}

export function DateRangePicker({ start, end, onApply, onPreset }: { start: string; end: string; onApply: (start: string, end: string) => void; onPreset: (start: string, end: string) => void }) {
  const today = startOfLocalDay(new Date());
  const initialBase = new Date(today.getFullYear(), today.getMonth() - 1, 1);
  const [baseMonth, setBaseMonth] = useState(initialBase);
  const [draftStart, setDraftStart] = useState(start);
  const [draftEnd, setDraftEnd] = useState(end);
  const applyPreset = (kind: 'week' | 'month' | '7d' | '14d' | '30d') => {
    let from = today;
    if (kind === 'week') from = addLocalDays(today, -today.getDay());
    if (kind === 'month') from = new Date(today.getFullYear(), today.getMonth(), 1);
    if (kind === '7d') from = addLocalDays(today, -6);
    if (kind === '14d') from = addLocalDays(today, -13);
    if (kind === '30d') from = addLocalDays(today, -29);
    onPreset(dateKey(from), dateKey(today));
  };
  const chooseDay = (day: string) => {
    if (!draftStart || (draftStart && draftEnd) || day < draftStart) {
      setDraftStart(day);
      setDraftEnd('');
      return;
    }
    setDraftEnd(day);
  };
  const renderMonth = (month: Date) => {
    const first = new Date(month.getFullYear(), month.getMonth(), 1);
    const totalDays = new Date(month.getFullYear(), month.getMonth() + 1, 0).getDate();
    const blanks = Array.from({ length: first.getDay() });
    const days = Array.from({ length: totalDays }, (_, index) => new Date(month.getFullYear(), month.getMonth(), index + 1));
    return (
      <div className="rangeCalendarMonth">
        <Text className="rangeCalendarTitle">{month.toLocaleDateString(undefined, { month: 'long', year: 'numeric' })}</Text>
        <div className="rangeCalendarWeekdays">{['Su', 'Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa'].map(day => <span key={day}>{day}</span>)}</div>
        <div className="rangeCalendarGrid">
          {blanks.map((_, index) => <span key={`blank-${index}`} />)}
          {days.map(day => {
            const key = dateKey(day);
            const isStart = key === draftStart;
            const isEnd = key === draftEnd;
            const inRange = Boolean(draftStart && draftEnd && key > draftStart && key < draftEnd);
            const isFuture = day > today;
            const isToday = key === dateKey(today);
            return <button key={key} type="button" className={[isStart || isEnd ? 'selected' : inRange ? 'inRange' : '', isToday ? 'today' : ''].filter(Boolean).join(' ')} aria-current={isToday ? 'date' : undefined} disabled={isFuture} onClick={() => chooseDay(key)}>{day.getDate()}</button>;
          })}
        </div>
      </div>
    );
  };
  return (
    <div className="rangePickerShell">
      <div className="rangePresetList">
        <button type="button" onClick={() => applyPreset('week')}>Week to date</button>
        <button type="button" onClick={() => applyPreset('month')}>Month to date</button>
        <button type="button" onClick={() => applyPreset('7d')}>Last 7 days</button>
        <button type="button" onClick={() => applyPreset('14d')}>Last 14 days</button>
        <button type="button" onClick={() => applyPreset('30d')}>Last 30 days</button>
      </div>
      <div className="rangeCalendarPane">
        <button type="button" className="rangeNavButton" aria-label="Previous month" onClick={() => setBaseMonth(new Date(baseMonth.getFullYear(), baseMonth.getMonth() - 1, 1))}>‹</button>
        <div className="rangeCalendarMonths">{renderMonth(baseMonth)}{renderMonth(new Date(baseMonth.getFullYear(), baseMonth.getMonth() + 1, 1))}</div>
        <button type="button" className="rangeNavButton" aria-label="Next month" onClick={() => setBaseMonth(new Date(baseMonth.getFullYear(), baseMonth.getMonth() + 1, 1))}>›</button>
        <div className="rangePickerActions">
          <Text size="sm" c="dimmed">{draftStart || 'Start'} → {draftEnd || 'End'}</Text>
          <Button size="sm" onClick={() => onApply(draftStart, draftEnd || draftStart)} disabled={!draftStart}>Apply</Button>
        </div>
      </div>
    </div>
  );
}

/** Top of the y axis. Costs can be far below 1, so they only fall back to 1 when all are zero. */
function chartMax(values: number[], cost: boolean) {
  return cost ? Math.max(0, ...values) || 1 : Math.max(1, ...values);
}

/** With `cost`, `total_tokens` holds US dollars. */
export function ModelDailyTokenChart({ points, days, hiddenModels, onToggleModel, cost = false }: { cost?: boolean; points: ModelDailyUsagePoint[]; days: string[]; hiddenModels: string[]; onToggleModel: (model: string) => void }) {
  const [hoveredDay, setHoveredDay] = useState<{ x: number; y: number; day: string } | null>(null);
  const width = 760;
  const height = 350;
  const padding = { top: 24, right: 20, bottom: 70, left: 58 };
  const models = Array.from(new Set(points.map(point => point.model)));
  const visibleModels = models.filter(model => !hiddenModels.includes(model));
  const totalsByDay = new Map<string, number>();
  for (const point of points) {
    if (!hiddenModels.includes(point.model)) {
      totalsByDay.set(point.day, (totalsByDay.get(point.day) ?? 0) + point.total_tokens);
    }
  }
  const maxValue = chartMax(Array.from(totalsByDay.values()), cost);
  const plotWidth = width - padding.left - padding.right;
  const plotHeight = height - padding.top - padding.bottom;
  const groupWidth = days.length > 0 ? plotWidth / days.length : plotWidth;
  const barWidth = Math.max(8, Math.min(28, groupWidth * 0.58));
  const yFor = (value: number) => padding.top + plotHeight - (value / maxValue) * plotHeight;
  const colorFor = (model: string) => modelChartColors[Math.max(0, models.indexOf(model)) % modelChartColors.length];
  const valueFor = (day: string, model: string) => points.find(point => point.day === day && point.model === model)?.total_tokens ?? 0;
  const hoveredRows = hoveredDay ? visibleModels.map(model => ({ model, tokens: valueFor(hoveredDay.day, model), color: colorFor(model) })).filter(row => row.tokens > 0) : [];

  if (days.length === 0) {
    return <div className="lineChartEmpty"><Text c="dimmed">No token usage logged yet.</Text></div>;
  }

  return (
    <div className="modelTokenChartWrap">
      <svg viewBox={`0 0 ${width} ${height}`} role="img" aria-label={cost ? 'Daily cost by model' : 'Daily token usage by model'} className="modelTokenChart">
        {[0, 0.25, 0.5, 0.75, 1].map((ratio) => {
          const y = padding.top + plotHeight - ratio * plotHeight;
          return <g key={ratio}><line x1={padding.left} x2={width - padding.right} y1={y} y2={y} className="chartGrid" /><text x={padding.left - 10} y={y + 4} textAnchor="end" className="chartAxisText">{cost ? formatCostAxis(maxValue * ratio) : formatCompact(Math.round(maxValue * ratio))}</text></g>;
        })}
        {days.map((day, dayIndex) => {
          let stacked = 0;
          const x = padding.left + dayIndex * groupWidth + (groupWidth - barWidth) / 2;
          return <g key={day}>{visibleModels.map((model) => {
            const value = valueFor(day, model);
            if (value <= 0) return null;
            const yTop = yFor(stacked + value);
            const yBottom = yFor(stacked);
            stacked += value;
            return <rect key={`${day}-${model}`} x={x} y={yTop} width={barWidth} height={Math.max(2, yBottom - yTop)} rx="4" fill={colorFor(model)} opacity="0.88" onMouseEnter={() => setHoveredDay({ x: x + barWidth / 2, y: yTop, day })} onMouseMove={() => setHoveredDay({ x: x + barWidth / 2, y: yTop, day })} onMouseLeave={() => setHoveredDay(null)} />;
          })}{stacked <= 0 ? <rect key={`${day}-zero`} x={x} y={yFor(0) - 3} width={barWidth} height={3} rx="2" className="zeroUsageBar" onMouseEnter={() => setHoveredDay({ x: x + barWidth / 2, y: yFor(0) - 3, day })} onMouseMove={() => setHoveredDay({ x: x + barWidth / 2, y: yFor(0) - 3, day })} onMouseLeave={() => setHoveredDay(null)} /> : null}<text x={x + barWidth / 2} y={height - 36} textAnchor="middle" className="chartAxisText">{shortDate(day)}</text></g>;
        })}
        <text x={padding.left + plotWidth / 2} y={height - 10} textAnchor="middle" className="chartAxisTitle">Date</text>
        {hoveredDay ? <g className="chartTooltip chartTooltipList" transform={`translate(${Math.min(width - 330, Math.max(220, hoveredDay.x))} ${Math.max(92, hoveredDay.y - 96)})`}><rect x="-210" y="-72" width="420" height={Math.max(100, 56 + hoveredRows.length * 26)} rx="14" /><text x="-188" y="-46" textAnchor="start" className="chartTooltipTitle">{hoveredDay.day}</text><line x1="-188" x2="188" y1="-28" y2="-28" className="chartTooltipDivider" />{hoveredRows.map((row, index) => <g key={row.model} transform={`translate(0 ${index * 26})`}><rect x="-188" y="-14" width="10" height="10" rx="3" fill={row.color} /><text x="-170" y="-5" textAnchor="start" className="chartTooltipText" fill={row.color}>{row.model}</text><text x="188" y="-5" textAnchor="end" className="chartTooltipValue">{cost ? formatCost(row.tokens) : row.tokens.toLocaleString()}</text></g>)}</g> : null}
      </svg>
      <Group gap="md" className="chartLegend modelLegend">{models.slice(0, 10).map(model => <button key={model} type="button" className={hiddenModels.includes(model) ? 'modelLegendButton inactive' : 'modelLegendButton'} aria-pressed={!hiddenModels.includes(model)} title={hiddenModels.includes(model) ? `Show ${model}` : `Hide ${model}`} onClick={() => onToggleModel(model)}><span className="legendDot" style={{ background: colorFor(model) }} />{model}</button>)}</Group>
    </div>
  );
}

export function TokenUsageLineChart({ points }: { points: TokenUsagePoint[] }) {
  const width = 760;
  const height = 260;
  const padding = { top: 24, right: 28, bottom: 38, left: 58 };
  const plotWidth = width - padding.left - padding.right;
  const plotHeight = height - padding.top - padding.bottom;
  const maxValue = Math.max(1, ...points.map((point) => point.total_tokens));
  const xFor = (index: number) => padding.left + (points.length <= 1 ? plotWidth : (index / (points.length - 1)) * plotWidth);
  const yFor = (value: number) => padding.top + plotHeight - (value / maxValue) * plotHeight;
  const pathFor = (key: 'input_tokens' | 'output_tokens' | 'total_tokens') => {
    if (points.length === 0) return '';
    if (points.length === 1) {
      const x1 = padding.left;
      const x2 = padding.left + plotWidth;
      const y = yFor(points[0][key]);
      return `M ${x1} ${y} L ${x2} ${y}`;
    }
    return points.map((point, index) => `${index === 0 ? 'M' : 'L'} ${xFor(index)} ${yFor(point[key])}`).join(' ');
  };
  const lastPoint = points[points.length - 1];

  if (points.length === 0) {
    return <div className="lineChartEmpty"><Text c="dimmed">No token usage logged yet.</Text></div>;
  }

  return (
    <div className="lineChartWrap">
      <svg viewBox={`0 0 ${width} ${height}`} role="img" aria-label="Daily token usage line chart" className="lineChart">
        {[0, 0.25, 0.5, 0.75, 1].map((ratio) => {
          const y = padding.top + plotHeight - ratio * plotHeight;
          const value = Math.round(maxValue * ratio);
          return <g key={ratio}><line x1={padding.left} x2={width - padding.right} y1={y} y2={y} className="chartGrid" /><text x={padding.left - 10} y={y + 4} textAnchor="end" className="chartAxisText">{formatCompact(value)}</text></g>;
        })}
        <path d={pathFor('total_tokens')} className="chartLine chartLineTotal" />
        <path d={pathFor('input_tokens')} className="chartLine chartLineInput" />
        <path d={pathFor('output_tokens')} className="chartLine chartLineOutput" />
        {points.map((point, index) => <circle key={`${point.day}-total`} cx={xFor(index)} cy={yFor(point.total_tokens)} r={index === points.length - 1 ? 5 : 3} className="chartPointTotal" />)}
        {lastPoint ? <text x={width - padding.right} y={height - 12} textAnchor="end" className="chartAxisText">{lastPoint.day}</text> : null}
        <text x={padding.left} y={height - 12} textAnchor="start" className="chartAxisText">{points[0].day}</text>
      </svg>
    </div>
  );
}

export function InferenceDefaultsCard({ currentUser, embedded = false }: { currentUser: UserAccount; embedded?: boolean }) {
  const settings = useAsyncData<SettingsRecord>(
    () => invoke('get_settings', { requesterRole: currentUser.role }),
    [currentUser.role],
  );
  const [params, setParams] = useState<InferenceParams>({});
  const [saving, setSaving] = useState(false);
  const [saveMsg, setSaveMsg] = useState<string | null>(null);

  useEffect(() => {
    if (settings.data?.inference_defaults) setParams(settings.data.inference_defaults);
  }, [settings.data?.inference_defaults]);

  const save = async () => {
    if (!settings.data) return;
    setSaving(true);
    setSaveMsg(null);
    try {
      const updated = await invoke<SettingsRecord>('save_settings', {
        input: { ...settings.data, inference_defaults: Object.keys(params).length > 0 ? params : null },
        requesterRole: currentUser.role,
      });
      settings.setData(updated);
      setSaveMsg('Saved.');
    } catch (err) {
      setSaveMsg(String(err));
    } finally {
      setSaving(false);
    }
  };

  const inner = (
    <Stack gap="md">
      <div className="loadSettingsIntro">
        <Text fw={700} size="sm">Inference Defaults</Text>
        <Text size="xs" c="dimmed">Default hyperparameters applied to every chat request. Override per-session from the Chat tab sidebar.</Text>
      </div>
      <InferenceParamsPanel params={params} onChange={setParams} title="Default Parameters" compact />
      {isWeb ? null : (
        <div style={{ padding: '0 16px 16px' }}>
          <Button size="xs" onClick={save} loading={saving} disabled={!settings.data}>Save defaults</Button>
          {saveMsg ? <Text size="xs" c={saveMsg === 'Saved.' ? 'teal' : 'red'} mt={4}>{saveMsg}</Text> : null}
        </div>
      )}
    </Stack>
  );

  if (embedded) return inner;
  return (
    <Card withBorder p={0} className="loadSettingsCard">
      {inner}
    </Card>
  );
}

export function Metric({ label, value, tone = 'blue', values = [] }: { label: string; value: number; tone?: string; values?: number[] }) {
  return <Card withBorder className={`metricCard metric-${tone}`}><Text c="dimmed" size="sm">{label}</Text><Title>{value.toLocaleString()}</Title><MetricSparkline values={values} tone={tone} /></Card>;
}

export type DonutSlice = { label: string; value: number; color: string };

export function buildSlices(items: { label: string; value: number }[], maxSlices = 5): DonutSlice[] {
  const sorted = items.filter(item => item.value > 0).sort((a, b) => b.value - a.value);
  const head = sorted.slice(0, maxSlices);
  const rest = sorted.slice(maxSlices).reduce((sum, item) => sum + item.value, 0);
  const all = rest > 0 ? [...head, { label: 'Other', value: rest }] : head;
  return all.map((item, index) => ({ ...item, color: modelChartColors[index % modelChartColors.length] }));
}

export function DonutCard({ title, subtitle, slices, unit = '', onOpen, onSelect, selected = [], format = formatCompact, emptyText = 'No usage in this range.' }: {
  format?: (value: number) => string;
  emptyText?: string;
  title: string;
  subtitle: string;
  slices: DonutSlice[];
  unit?: string;
  /** Shows a Details button in the card header. */
  onOpen?: () => void;
  /** Makes legend rows buttons (e.g. to filter by that model). */
  onSelect?: (label: string) => void;
  selected?: string[];
}) {
  const [active, setActive] = useState<number | null>(null);
  const total = slices.reduce((sum, slice) => sum + slice.value, 0);
  const size = 200;
  const stroke = 16;
  const radius = 76;
  const circumference = 2 * Math.PI * radius;
  const gap = slices.length > 1 ? 5 : 0;
  const focus = active !== null ? slices[active] : slices[0];
  const ticks = Array.from({ length: 60 }, (_, index) => {
    const angle = (index / 60) * 2 * Math.PI;
    const outer = 97;
    const inner = index % 5 === 0 ? 91 : 94;
    return <line key={index} x1={100 + outer * Math.sin(angle)} y1={100 - outer * Math.cos(angle)} x2={100 + inner * Math.sin(angle)} y2={100 - inner * Math.cos(angle)} className="donutTick" />;
  });
  let offset = 0;
  return (
    <Card withBorder className="donutCard">
      <div className="donutHeader">
        <div>
          <Text component="h2" className="lbl cardTitle">{title}</Text>
          <Text className="panelSub">{subtitle}</Text>
        </div>
        {onOpen ? <Button size="compact-sm" variant="default" className="donutDetailsButton" leftSection={<Bi name="arrows-angle-expand" />} onClick={onOpen} aria-label={`Open ${title.toLowerCase()} details`}>Details</Button> : null}
      </div>
      <div className="donutWrap">
        <svg viewBox={`0 0 ${size} ${size}`} className="donutSvg" role="img" aria-label={title}>
          {ticks}
          <circle cx={100} cy={100} r={radius} className="donutTrack" strokeWidth={stroke} />
          <g transform="rotate(-90 100 100)">
            {total > 0 ? slices.map((slice, index) => {
              const full = (slice.value / total) * circumference;
              const length = Math.max(0.5, full - gap);
              const start = offset;
              offset += full;
              return <circle key={slice.label} cx={100} cy={100} r={radius} fill="none" stroke={slice.color} strokeWidth={active === index ? stroke + 4 : stroke} strokeDasharray={`${length} ${circumference - length}`} strokeDashoffset={-(start + gap / 2)} opacity={active === null || active === index ? 1 : 0.35} onMouseEnter={() => setActive(index)} onMouseLeave={() => setActive(null)} />;
            }) : null}
          </g>
        </svg>
        <div className="donutCenter">
          <span className="donutPercent num" style={{ color: focus && total > 0 ? focus.color : undefined }}>{focus && total > 0 ? `${((focus.value / total) * 100).toFixed(1)}%` : '—'}</span>
          <span className="donutLabel">{focus && total > 0 ? focus.label : 'No data'}</span>
        </div>
      </div>
      <div className="donutLegend well">
        {slices.length === 0 ? <Text size="sm" c="dimmed">{emptyText}</Text> : slices.map((slice, index) => {
          const selectable = Boolean(onSelect) && slice.label !== 'Other';
          const picked = selected.includes(slice.label);
          const className = ['donutLegendRow', active === index ? 'active' : '', selectable ? 'selectable' : '', picked ? 'picked' : ''].filter(Boolean).join(' ');
          const content = <>
            <span className="legendSwatch" style={{ background: slice.color }} />
            <span className="donutLegendName" title={slice.label}>{slice.label}</span>
            {picked ? <Bi name="funnel-fill" className="donutLegendPicked" /> : null}
            <span className="donutLegendValue num">{format(slice.value)}{unit}</span>
          </>;
          return selectable
            ? <button key={slice.label} type="button" className={className} aria-pressed={picked} onClick={() => onSelect?.(slice.label)} onMouseEnter={() => setActive(index)} onMouseLeave={() => setActive(null)} onFocus={() => setActive(index)} onBlur={() => setActive(null)}>{content}</button>
            : <div key={slice.label} className={className} onMouseEnter={() => setActive(index)} onMouseLeave={() => setActive(null)}>{content}</div>;
        })}
      </div>
    </Card>
  );
}

function OdometerWheel({ digit }: { digit: string }) {
  return (
    <span className="odometerWheel" aria-hidden="true">
      <span className="odometerStrip" style={{ transform: `translateY(-${Number(digit) * 10}%)` }}>
        {Array.from({ length: 10 }, (_, n) => <span key={n}>{n}</span>)}
      </span>
    </span>
  );
}

/** Mechanical-counter readout: one rolling wheel per digit, grouped in threes. */
export function Odometer({ value, minDigits = 7 }: { value: number; minDigits?: number }) {
  const digits = String(Math.max(0, Math.round(value))).padStart(minDigits, '0').split('');
  return (
    <div className={digits.length > 9 ? 'odometer well compact' : 'odometer well'} role="img" aria-label={`${Math.round(value).toLocaleString()} tokens`}>
      {digits.map((digit, index) => {
        const fromRight = digits.length - index;
        return (
          <React.Fragment key={index}>
            {index > 0 && fromRight % 3 === 0 ? <span className="odometerGap" /> : null}
            <OdometerWheel digit={digit} />
          </React.Fragment>
        );
      })}
    </div>
  );
}

/** The same counter for US dollars: four decimals, or two from $1,000 up. */
export function CostOdometer({ value }: { value: number }) {
  const [whole, decimals] = value.toFixed(value < 1000 ? 4 : 2).split('.');
  const digits = whole.padStart(3, '0').split('');
  return (
    <div className="odometer well compact" role="img" aria-label={`${formatCost(value)} US dollars`}>
      <span className="odometerSymbol" aria-hidden="true">$</span>
      {digits.map((digit, index) => (
        <React.Fragment key={index - digits.length}>
          {index > 0 && (digits.length - index) % 3 === 0 ? <span className="odometerGap" /> : null}
          <OdometerWheel digit={digit} />
        </React.Fragment>
      ))}
      <span className="odometerSymbol" aria-hidden="true">.</span>
      {decimals.split('').map((digit, index) => <OdometerWheel key={index} digit={digit} />)}
    </div>
  );
}

export type MeterView = 'tokens' | 'cost';
const meterViewOptions: { value: MeterView; label: string }[] = [{ value: 'tokens', label: 'Tokens' }, { value: 'cost', label: 'Cost' }];
/** Tokens or cost. Every copy on the page shares one value, so all panels show the same unit. */
function ViewSwitch({ view, onChange }: { view: MeterView; onChange: (view: MeterView) => void }) {
  return <Segmented<MeterView> label="Show tokens or cost" options={meterViewOptions} value={view} onSelect={onChange} />;
}

type MeterReadout = { label: string; value: string; unit?: string };

export function MeterCard({ rangeText, total, readouts, inputShare, peak, cost, activeDays, view, onViewChange }: { view: MeterView; onViewChange: (view: MeterView) => void; rangeText: string; total: number; readouts: MeterReadout[]; inputShare: number | null; peak: string | null; cost: CostSummary | null; activeDays: number }) {
  const header = (title: string) => (
    <div className="meterHeader">
      <Text component="h2" className="lbl cardTitle">{title} · {rangeText}</Text>
      <ViewSwitch view={view} onChange={onViewChange} />
    </div>
  );
  if (view === 'cost') {
    const unpriced = cost?.unpriced ?? [];
    const unpricedTokens = unpriced.reduce((sum, item) => sum + item.tokens, 0);
    const pricedModels = cost?.priced_models ?? 0;
    // Nothing in range has a price: say so instead of showing $0.
    const noPrices = pricedModels === 0 && unpriced.length > 0;
    const money = (value: number) => (noPrices ? '—' : formatCost(value));
    const totalCost = cost?.total ?? 0;
    const share = totalCost > 0 ? Math.round(((cost?.input ?? 0) / totalCost) * 100) : null;
    const peakCost = (cost?.daily ?? []).reduce<{ day: string; cost: number } | null>((best, p) => (p.cost > (best?.cost ?? 0) ? p : best), null);
    const costReadouts: MeterReadout[] = [
      { label: 'Input cost', value: money(cost?.input ?? 0) },
      { label: 'Output cost', value: money(cost?.output ?? 0) },
      { label: 'Priced requests', value: (cost?.priced_requests ?? 0).toLocaleString() },
      { label: 'Per request', value: cost?.priced_requests ? formatCost(totalCost / cost.priced_requests) : '—' },
      { label: 'Priced models', value: `${pricedModels} / ${pricedModels + unpriced.length}` },
      { label: 'Active days', value: String(activeDays) },
    ];
    return (
      <Card withBorder className="meterCard">
        {header('Total cost')}
        <div className="meterBody">
          {noPrices ? <div className="odometer well meterNoPrice">No prices set</div> : <CostOdometer value={totalCost} />}
          <div className="meterReadouts">
            {costReadouts.map((item) => <div key={item.label} className="meterReadout"><span className="lbl">{item.label}</span><b className="num">{item.value}</b></div>)}
          </div>
        </div>
        {unpriced.length > 0 ? (
          <div className="meterUnpriced" title={unpriced.map(item => `${item.model}: ${item.tokens.toLocaleString()} tokens`).join('\n')}>
            <Bi name="exclamation-triangle" />
            <span>Not in the total: {formatCompact(unpricedTokens)} tokens from {unpriced.length === 1 ? '1 model' : `${unpriced.length} models`} without a price ({unpriced.slice(0, 3).map(item => item.model).join(', ')}{unpriced.length > 3 ? `, +${unpriced.length - 3} more` : ''}).</span>
          </div>
        ) : null}
        <div className="meterCaption">
          <span>{share === null ? 'USD at current model prices' : `Input ${share}% · Output ${100 - share}% · USD at current model prices`}</span>
          {peakCost ? <span>Peak day {shortDate(peakCost.day)} · {formatCost(peakCost.cost)}</span> : null}
        </div>
      </Card>
    );
  }
  return (
    <Card withBorder className="meterCard">
      {header('Total tokens')}
      <div className="meterBody">
        <Odometer value={total} />
        <div className="meterReadouts">
          {readouts.map((item) => <div key={item.label} className="meterReadout"><span className="lbl">{item.label}</span><b className="num">{item.value}{item.unit ? <em>{item.unit}</em> : null}</b></div>)}
        </div>
      </div>
      <div className="meterCaption">
        <span>{inputShare === null ? 'No tokens in this range' : `Input ${Math.round(inputShare * 100)}% · Output ${100 - Math.round(inputShare * 100)}%`}</span>
        {peak ? <span>Peak day {peak}</span> : null}
      </div>
    </Card>
  );
}

export function LoadedModelsCard({ models }: { models: QueueModelSummary[] | null }) {
  return (
    <Card withBorder className="loadedCard">
      <Text component="h2" className="lbl cardTitle">Loaded models</Text>
      {!models || models.length === 0 ? (
        <Text size="sm" c="dimmed" mt="sm">No model is loaded. Load one on the Server &amp; models page.</Text>
      ) : models.map((model) => {
        const busy = model.running > 0;
        const cells = Math.max(8, model.slots + model.queued);
        return (
          <div key={model.model} className="loadedRow">
            <div className="loadedTop"><span className="loadedName num" title={model.model}>{model.model}</span><span className={busy ? 'stateTag busy' : 'stateTag'}>{busy ? 'Answering' : 'Idle'}</span></div>
            <div className="slotTicks" aria-hidden="true">
              {Array.from({ length: cells }, (_, index) => <i key={index} className={index < model.running ? 'run' : index < model.running + model.queued ? 'wait' : ''} />)}
            </div>
            <div className="loadedMeta num"><span>{model.running} / {model.slots} slots busy</span><span>{model.queued} waiting</span></div>
          </div>
        );
      })}
    </Card>
  );
}

export type TrendMetric = 'total_tokens' | 'requests' | 'input_tokens' | 'output_tokens';

/** With `cost`, the token fields of `points` hold US dollars. */
export function TrendAreaChart({ points, metric, tone, cost = false }: { cost?: boolean; points: { day: string; requests: number; input_tokens: number; output_tokens: number; total_tokens: number }[]; metric: TrendMetric; tone: string }) {
  const [hover, setHover] = useState<number | null>(null);
  const wrapRef = React.useRef<HTMLDivElement>(null);
  const [measured, setMeasured] = useState(900);
  useEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const update = () => setMeasured(Math.max(320, Math.round(el.clientWidth)));
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  const width = measured;
  const height = 300;
  const pad = { top: 20, right: cost ? 68 : 56, bottom: 36, left: 12 };
  const plotW = width - pad.left - pad.right;
  const plotH = height - pad.top - pad.bottom;
  if (points.length === 0) return <div className="lineChartEmpty" ref={wrapRef}><Text c="dimmed">No usage logged yet.</Text></div>;
  const values = points.map(point => point[metric]);
  const costAxis = cost && metric !== 'requests';
  const maxValue = chartMax(values, costAxis);
  const xFor = (index: number) => pad.left + (points.length <= 1 ? plotW / 2 : (index / (points.length - 1)) * plotW);
  const yFor = (value: number) => pad.top + plotH - (value / maxValue) * plotH;
  const line = values.map((value, index) => `${index === 0 ? 'M' : 'L'} ${xFor(index)} ${yFor(value)}`).join(' ');
  const area = `${line} L ${xFor(values.length - 1)} ${pad.top + plotH} L ${xFor(0)} ${pad.top + plotH} Z`;
  const tickEvery = Math.max(1, Math.ceil(points.length / 8));
  const gradId = `trendGrad-${tone}`;
  const onMove = (event: React.MouseEvent<SVGSVGElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    const x = ((event.clientX - rect.left) / rect.width) * width;
    const index = points.length <= 1 ? 0 : Math.round(((x - pad.left) / plotW) * (points.length - 1));
    setHover(Math.max(0, Math.min(points.length - 1, index)));
  };
  const hp = hover !== null ? points[hover] : null;
  const hx = hover !== null ? xFor(hover) : 0;
  const tipLeft = hx > width * 0.6;
  return (
    <div ref={wrapRef} className="trendChartWrap"><svg width={width} height={height} viewBox={`0 0 ${width} ${height}`} className={`trendChart trend-${tone}`} role="img" aria-label="Usage trend" onMouseMove={onMove} onMouseLeave={() => setHover(null)}>
      <defs>
        <linearGradient id={gradId} x1="0" x2="0" y1="0" y2="1"><stop offset="0%" className="trendStopTop" /><stop offset="100%" className="trendStopBottom" /></linearGradient>
      </defs>
      {[0, 0.25, 0.5, 0.75, 1].map(ratio => {
        const y = pad.top + plotH - ratio * plotH;
        return <g key={ratio}><line x1={pad.left} x2={width - pad.right} y1={y} y2={y} className="chartGrid" strokeDasharray={ratio === 0 ? undefined : '4 6'} /><text x={width - pad.right + 10} y={y + 4} className="chartAxisText">{cost ? formatCostAxis(maxValue * ratio) : formatCompact(Math.round(maxValue * ratio))}</text></g>;
      })}
      <path d={area} fill={`url(#${gradId})`} />
      <path d={line} className="trendLine" />
      {points.map((point, index) => index % tickEvery === 0 ? <text key={point.day} x={xFor(index)} y={height - 10} textAnchor="middle" className="chartAxisText">{shortDate(point.day)}</text> : null)}
      {hp ? (
        <g>
          <line x1={hx} x2={hx} y1={pad.top} y2={pad.top + plotH} className="trendCursor" />
          <circle cx={hx} cy={yFor(hp[metric])} r="6" className="trendDot" />
          <g transform={`translate(${tipLeft ? hx - 234 : hx + 14} ${pad.top + 8})`} className="chartTooltip">
            <rect width="220" height="148" rx="12" />
            <text x="16" y="30" className="chartTooltipTitle" style={{ fontSize: 14 }}>{hp.day}</text>
            {([['Requests', hp.requests], ['Input', hp.input_tokens], ['Output', hp.output_tokens], ['Total', hp.total_tokens]] as [string, number][]).map(([label, value], i) => <g key={label} transform={`translate(0 ${i * 24})`}><text x="16" y="62" className="chartAxisText">{label}</text><text x="204" y="62" textAnchor="end" className="chartTooltipValue" style={{ fontSize: 13 }}>{cost && label !== 'Requests' ? formatCost(value) : value.toLocaleString()}</text></g>)}
          </g>
        </g>
      ) : null}
    </svg></div>
  );
}

export function DashboardPage({ currentUser }: { currentUser: UserAccount }) {
  const isPhone = useIsCompact(PHONE_WIDTH);
  const [scope, setScope] = useState<DashboardScope>(currentUser.role === 'admin' ? 'all' : 'mine');
  const [timeRange, setTimeRange] = useState<TimeRange>('7d');
  const [customOpen, setCustomOpen] = useState(false);
  const [customStart, setCustomStart] = useState('');
  const [customEnd, setCustomEnd] = useState('');
  const [hiddenChartModels, setHiddenChartModels] = useState<string[]>([]);
  const [filterUserId, setFilterUserId] = useState<string | null>(null);
  const [filterModel, setFilterModel] = useState<string | null>(null);
  const [chartTab, setChartTab] = useState<TrendMetric | 'by_model'>('total_tokens');
  const [view, setView] = useState<MeterView>('tokens');
  const [detailFocus, setDetailFocus] = useState<UsageDetailFocus | null>(null);
  const { startTs, endTs } = getTimeWindow(timeRange, customStart, customEnd);
  const { data: users } = useAsyncData<UserAccount[]>(
    () => currentUser.role === 'admin' ? invoke('list_users', { requesterRole: currentUser.role }) : Promise.resolve([]),
    [currentUser.role],
  );
  const { data, error, reload } = useAsyncData<DashboardSummary>(
    () => invoke('dashboard', {
      requesterUserId: currentUser.id,
      requesterRole: currentUser.role,
      scope,
      startTs,
      endTs,
      filterUserId: filterUserId ? Number(filterUserId) : null,
      filterModel: filterModel || null,
    }),
    [currentUser.id, currentUser.role, scope, startTs, endTs, filterUserId, filterModel],
  );
  const modelBreakdownTable = useTableState(data?.model_usage, (item) => item.model, {
    defaultShown: '10',
    filters: [
      { key: 'model', label: 'Model', value: (item) => item.model, allLabel: 'All models' },
    ],
  });
  const displayDailyUsage = useMemo(
    () => fillDailyUsageRange(data?.daily_usage ?? [], startTs, endTs),
    [data?.daily_usage, startTs, endTs],
  );
  const displayDays = useMemo(() => displayDailyUsage.map(point => point.day), [displayDailyUsage]);
  const modelUsage = data?.model_usage ?? [];
  const totalTokens = (data?.input_tokens ?? 0) + (data?.output_tokens ?? 0);
  const requestSlices = useMemo(() => buildSlices(modelUsage.map(m => ({ label: m.model, value: m.requests }))), [modelUsage]);
  const tokenSlices = useMemo(() => buildSlices(modelUsage.map(m => ({ label: m.model, value: m.input_tokens + m.output_tokens }))), [modelUsage]);
  const ioSlices: DonutSlice[] = [
    { label: 'Input', value: data?.input_tokens ?? 0, color: 'var(--accent)' },
    { label: 'Output', value: data?.output_tokens ?? 0, color: 'var(--cyan)' },
  ].filter(slice => slice.value > 0);
  const peakDay = displayDailyUsage.reduce<{ day: string; total_tokens: number } | null>((best, p) => (!best || p.total_tokens > best.total_tokens ? p : best), null);
  const isCost = view === 'cost';
  const cost = data?.cost ?? null;
  const unpricedCount = cost?.unpriced.length ?? 0;
  const noPrices = cost !== null && cost.priced_models === 0 && unpricedCount > 0;
  const costEmptyText = noPrices ? 'No model in this range has a price.' : 'No cost in this range.';
  const costSlices = useMemo(() => buildSlices((cost?.models ?? []).filter(m => m.priced).map(m => ({ label: m.model, value: m.input + m.output }))), [cost]);
  const ioCostSlices: DonutSlice[] = [
    { label: 'Input', value: cost?.input ?? 0, color: 'var(--accent)' },
    { label: 'Output', value: cost?.output ?? 0, color: 'var(--cyan)' },
  ].filter(slice => slice.value > 0);
  const dailyCost = useMemo(() => {
    const byDay = new Map((cost?.daily ?? []).map(point => [point.day, point]));
    return displayDailyUsage.map(({ day, requests }) => {
      const point = byDay.get(day);
      return { day, requests, input_tokens: point?.input ?? 0, output_tokens: point?.output ?? 0, total_tokens: point?.cost ?? 0 };
    });
  }, [cost, displayDailyUsage]);
  const modelDailyCost = useMemo(() => (cost?.model_daily ?? []).map(({ day, model, cost: value }) => ({ day, model, total_tokens: value })), [cost]);
  const modelCostTable = useTableState<ModelCost>(cost?.models, (item) => item.model, {
    defaultShown: '10',
    filters: [
      { key: 'model', label: 'Model', value: (item) => item.model, allLabel: 'All models' },
      { key: 'price', label: 'Price', value: (item) => (item.priced ? 'set' : 'unpriced'), options: [{ value: 'set', label: 'Set' }, { value: 'unpriced', label: 'Unpriced' }] },
    ],
  });
  const activeDays = displayDailyUsage.filter(p => p.requests > 0).length;
  const readouts = [
    { label: 'Input', value: formatCompact(data?.input_tokens ?? 0) },
    { label: 'Output', value: formatCompact(data?.output_tokens ?? 0) },
    { label: 'Requests', value: (data?.request_count ?? 0).toLocaleString() },
    { label: 'Per request', value: data?.request_count ? formatCompact(Math.round(totalTokens / data.request_count)) : '—', unit: data?.request_count ? 'tok' : undefined },
    { label: 'Models', value: String(modelUsage.length) },
    { label: 'Active days', value: String(activeDays) },
  ];
  const usage = useAsyncData<UserUsage[]>(
    () => invoke('user_usage', { requesterUserId: currentUser.id, requesterRole: currentUser.role, scope }),
    [currentUser.id, currentUser.role, scope],
  );
  const queue = useAsyncData<QueueSnapshot>(
    () => invoke('queue_status', { requesterUserId: currentUser.id, requesterRole: currentUser.role, scope: 'mine' }),
    [currentUser.id, currentUser.role],
  );
  useEffect(() => {
    const id = setInterval(() => { void queue.reload(); }, 5000);
    return () => clearInterval(id);
  }, [queue.reload]);
  const scopeValue = scope === 'mine' ? 'mine' : filterUserId ? `user:${filterUserId}` : 'all';
  const scopeOptions = [
    ...(currentUser.role === 'admin' ? [{ value: 'all', label: 'Everyone' }] : []),
    { value: 'mine', label: 'Only me' },
    ...(currentUser.role === 'admin' ? (users ?? []).filter(u => u.id !== currentUser.id).map(u => ({ value: `user:${u.id}`, label: u.display_name || u.username })) : []),
  ];
  const changeScope = (value: string | null) => {
    if (!value || value === 'all') { setScope('all'); setFilterUserId(null); return; }
    if (value === 'mine') { setScope('mine'); setFilterUserId(null); return; }
    setScope('all');
    setFilterUserId(value.slice(5));
  };
  const selectRange = (range: TimeRange) => {
    if (range === 'custom') {
      setCustomOpen(true);
    }
    setTimeRange(range);
  };
  const toggleChartModel = (model: string) => {
    setHiddenChartModels((hidden) => hidden.includes(model) ? hidden.filter(item => item !== model) : [...hidden, model]);
  };
  const downloadShownCsv = () => {
    if (!data) return;
    const totalTokens = (data.input_tokens ?? 0) + (data.output_tokens ?? 0);
    const csv = [
      ['Summary'],
      ['Scope', scope],
      ['Range', rangeLabel(timeRange, customStart, customEnd)],
      ['Total requests', data.request_count],
      ['Input tokens', data.input_tokens],
      ['Output tokens', data.output_tokens],
      ['Total tokens', totalTokens],
      [],
      ['Daily usage'],
      ['Date', 'Requests', 'Input tokens', 'Output tokens', 'Total tokens'],
      ...displayDailyUsage.map(point => [point.day, point.requests, point.input_tokens, point.output_tokens, point.total_tokens]),
      [],
      ['Model breakdown'],
      ['Model', 'Provider', 'Requests', 'Input tokens', 'Output tokens', 'Total tokens'],
      ...(data.model_usage ?? []).map(item => [item.model, 'Local', item.requests, item.input_tokens, item.output_tokens, item.input_tokens + item.output_tokens]),
    ].map(csvRow).join('\n');
    downloadTextFile(`llmeter-overview-${dateKey(new Date())}.csv`, csv, 'text/csv;charset=utf-8');
  };
  const rangeText = rangeLabel(timeRange, customStart, customEnd);
  return <Stack>
    <Header title="Overview" subtitle="Tokens metered through this machine." onRefresh={() => { void reload(); void usage.reload(); }} actions={<Button variant="default" leftSection={<Bi name="download" />} onClick={downloadShownCsv} disabled={!data}>Export CSV</Button>} />
    {error ? <ErrorCard message={error} /> : null}
    <Group className="filterRail" gap="sm">
      {scopeOptions.length > 1 ? <Select size="sm" w={170} aria-label="Whose usage" data={scopeOptions} value={scopeValue} onChange={changeScope} allowDeselect={false} /> : null}
      <Select
        size="sm"
        w={220}
        aria-label="Model"
        placeholder="All models"
        clearable
        data={Array.from(new Set(data?.model_usage?.map(m => m.model) ?? [])).map(m => ({ value: m, label: m }))}
        value={filterModel}
        onChange={setFilterModel}
      />
      <Segmented<TimeRange> label="Time range" options={timeRangeOptions} value={timeRange} onSelect={selectRange} />
      {timeRange === 'custom' && customStart ? <Text size="sm" c="dimmed">{customStart} → {customEnd || customStart}</Text> : null}
    </Group>
    <Modal opened={customOpen} onClose={() => setCustomOpen(false)} title="Select date range" centered size="auto">
      <DateRangePicker
        start={customStart}
        end={customEnd}
        onApply={(start, end) => {
          setCustomStart(start);
          setCustomEnd(end);
          setTimeRange('custom');
          setCustomOpen(false);
        }}
        onPreset={(start, end) => {
          setCustomStart(start);
          setCustomEnd(end);
          setTimeRange('custom');
          setCustomOpen(false);
        }}
      />
    </Modal>
    <div className="overviewHero">
      <MeterCard view={view} onViewChange={setView} cost={cost} activeDays={activeDays} rangeText={rangeText} total={totalTokens} readouts={readouts} inputShare={totalTokens > 0 ? (data?.input_tokens ?? 0) / totalTokens : null} peak={peakDay && peakDay.total_tokens > 0 ? `${shortDate(peakDay.day)} · ${formatCompact(peakDay.total_tokens)} tokens` : null} />
      <LoadedModelsCard models={queue.data?.models ?? null} />
    </div>
    <div className="meterHeader">
      <Text component="h2" className="lbl cardTitle">{isCost ? 'Cost share' : 'Usage share'}</Text>
      <ViewSwitch view={view} onChange={setView} />
    </div>
    <SimpleGrid className="metricRail" cols={{ base: 1, sm: 3 }}>
      <DonutCard title="Requests by model" subtitle={rangeText} slices={requestSlices} onOpen={() => setDetailFocus('requests')} />
      {isCost ? <>
        <DonutCard title="Cost by model" subtitle={unpricedCount > 0 ? `${rangeText} · ${unpricedCount} unpriced not shown` : rangeText} slices={costSlices} format={formatCost} emptyText={costEmptyText} onOpen={() => setDetailFocus('tokens')} />
        <DonutCard title="Input vs output cost" subtitle={rangeText} slices={ioCostSlices} format={formatCost} emptyText={costEmptyText} onOpen={() => setDetailFocus('io')} />
      </> : <>
        <DonutCard title="Tokens by model" subtitle={rangeText} slices={tokenSlices} onOpen={() => setDetailFocus('tokens')} />
        <DonutCard title="Input vs output" subtitle={rangeText} slices={ioSlices} onOpen={() => setDetailFocus('io')} />
      </>}
    </SimpleGrid>
    <UsageDetailModal
      opened={detailFocus !== null}
      onClose={() => setDetailFocus(null)}
      currentUser={currentUser}
      users={users ?? []}
      focus={detailFocus ?? 'tokens'}
      initial={{ scope, filterUserId, model: filterModel, timeRange, customStart, customEnd }}
    />
    <Card withBorder className="dailyUsagePanel">
      <Group justify="space-between" align="center" className="dailyUsageHeader">
        <div className="chartTabs">
          {([['total_tokens', isCost ? 'Cost' : 'Tokens'], ['requests', 'Requests'], ['input_tokens', 'Input'], ['output_tokens', 'Output'], ['by_model', 'By model']] as [TrendMetric | 'by_model', string][]).map(([key, label]) => <button key={key} type="button" className={chartTab === key ? 'chartTab active' : 'chartTab'} aria-pressed={chartTab === key} onClick={() => setChartTab(key)}>{label}</button>)}
        </div>
        <ViewSwitch view={view} onChange={setView} />
      </Group>
      <div className="trendBody">
        {isCost && noPrices && chartTab !== 'requests'
          ? <div className="lineChartEmpty"><Text c="dimmed">{costEmptyText}</Text></div>
          : chartTab === 'by_model'
          ? <ModelDailyTokenChart cost={isCost} points={isCost ? modelDailyCost : data?.model_daily_usage ?? []} days={displayDays} hiddenModels={hiddenChartModels} onToggleModel={toggleChartModel} />
          : <TrendAreaChart cost={isCost} points={isCost ? dailyCost : displayDailyUsage} metric={chartTab} tone={chartTab === 'requests' ? 'green' : chartTab === 'input_tokens' ? 'blue' : chartTab === 'output_tokens' ? 'cyan' : 'blue'} />}
      </div>
    </Card>
    <Card withBorder><Group justify="space-between" align="end"><Group gap="md"><Text component="h2" className="lbl cardTitle">Model breakdown</Text><ViewSwitch view={view} onChange={setView} /></Group><TableControls {...(isCost ? modelCostTable : modelBreakdownTable).controls} searchPlaceholder="Model name…" /></Group>
      {isCost ? <>
        <Table.ScrollContainer minWidth={isPhone ? 0 : 760}>
          <Table mt="md" className="stackTable">
            <Table.Thead><Table.Tr><Table.Th>Model</Table.Th><Table.Th>Provider</Table.Th><Table.Th>Requests</Table.Th><Table.Th>Input cost</Table.Th><Table.Th>Output cost</Table.Th><Table.Th>Total cost</Table.Th></Table.Tr></Table.Thead>
            <Table.Tbody>{modelCostTable.rows.map((item) => {
              const money = (value: number) => (item.priced ? formatCost(value) : '—');
              return (
                <Table.Tr key={item.model}>
                  <Table.Td data-label="Model">{item.model}</Table.Td>
                  <Table.Td data-label="Provider"><Badge color="green" variant="light">Local</Badge></Table.Td>
                  <Table.Td data-label="Requests">{item.requests.toLocaleString()}</Table.Td>
                  <Table.Td data-label="Input cost">{money(item.input)}</Table.Td>
                  <Table.Td data-label="Output cost">{money(item.output)}</Table.Td>
                  <Table.Td data-label="Total cost">{item.priced ? money(item.input + item.output) : <Badge color="amber" variant="outline">Unpriced</Badge>}</Table.Td>
                </Table.Tr>
              );
            })}</Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        {modelCostTable.noMatches ? <NoMatches search={modelCostTable.search} filtered={modelCostTable.filtersActive} /> : null}
      </> : <>
        <Table.ScrollContainer minWidth={isPhone ? 0 : 760}><Table mt="md" className="stackTable"><Table.Thead><Table.Tr><Table.Th>Model</Table.Th><Table.Th>Provider</Table.Th><Table.Th>Requests</Table.Th><Table.Th>Input</Table.Th><Table.Th>Output</Table.Th><Table.Th>Total</Table.Th></Table.Tr></Table.Thead><Table.Tbody>{modelBreakdownTable.rows.map((item) => <Table.Tr key={item.model}><Table.Td data-label="Model">{item.model}</Table.Td><Table.Td data-label="Provider"><Badge color="green" variant="light">Local</Badge></Table.Td><Table.Td data-label="Requests">{item.requests.toLocaleString()}</Table.Td><Table.Td data-label="Input">{item.input_tokens.toLocaleString()}</Table.Td><Table.Td data-label="Output">{item.output_tokens.toLocaleString()}</Table.Td><Table.Td data-label="Total">{(item.input_tokens + item.output_tokens).toLocaleString()}</Table.Td></Table.Tr>)}</Table.Tbody></Table></Table.ScrollContainer>{modelBreakdownTable.noMatches ? <NoMatches search={modelBreakdownTable.search} filtered={modelBreakdownTable.filtersActive} /> : null}
      </>}
    </Card>
    <CurrentUsageCard usage={filterUserId ? usage.data?.filter((row) => row.target_id === Number(filterUserId)) : usage.data} error={usage.error} table={scope === 'all' && !filterUserId} />
  </Stack>;
}
