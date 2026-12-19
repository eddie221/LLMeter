import { useEffect, useMemo, useState } from 'react';
import { invoke, isWeb } from '../lib/backend';
import {
  calibrate,
  estimateFit,
  fetchConfigStructure,
  fetchGgufStructure,
  recommend,
  type Backend,
  type FitCalibration,
  type FitEstimate,
  type HardwareProfile,
  type ModelStructure,
  type SpeedSample,
} from '../lib/modelFit';

/** One downloadable version of a repo: a GGUF quant, the MLX weights, or a GGUF to convert to. */
export type FitCandidateOption = { key: string; label: string; size: number | null; quantName: string };

/** What the page knows about a Hugging Face repo before its structure is read. */
export type FitCandidate = {
  id: string;
  backend: Backend;
  options: FitCandidateOption[];
  structure: { kind: 'gguf' | 'config'; url: string; cacheKey: string } | null;
  totalParams: number | null;
  extraBytes: number;
};

export type FitOption = FitCandidateOption & { fit: FitEstimate };
export type RepoFit = { structure: ModelStructure | null; loading: boolean; options: FitOption[]; recommended: FitOption | null };

/** This machine's profile and speed calibration, loaded once per page. */
export function useMachineFit(enabled: boolean) {
  const [hardware, setHardware] = useState<HardwareProfile | null>(null);
  const [samples, setSamples] = useState<SpeedSample[]>([]);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!enabled || isWeb || hardware) return;
    invoke<HardwareProfile>('get_hardware_profile').then(setHardware).catch(err => setError(String(err)));
    invoke<SpeedSample[]>('get_speed_calibration').then(setSamples).catch(() => setSamples([]));
  }, [enabled, hardware]);
  const calibration: FitCalibration | null = useMemo(() => (hardware ? calibrate(hardware, samples) : null), [hardware, samples]);
  return { hardware, calibration, error };
}

/**
 * Reads every candidate's structure in the background (four at a time; cached in
 * localStorage) and estimates each option's fit as results arrive.
 */
export function useRepoFits(candidates: FitCandidate[], hardware: HardwareProfile | null, calibration: FitCalibration | null, speedWeight: number) {
  const [structures, setStructures] = useState<Record<string, ModelStructure | null>>({});
  const candidateKey = candidates.map(candidate => candidate.id).join('|');

  useEffect(() => {
    if (!hardware) return;
    let cancelled = false;
    const queue = candidates.filter(candidate => candidate.structure && !(candidate.id in structures));
    const worker = async () => {
      for (let next = queue.shift(); next && !cancelled; next = queue.shift()) {
        const source = next.structure!;
        const load = source.kind === 'gguf' ? fetchGgufStructure : fetchConfigStructure;
        const structure = await load(source.url, source.cacheKey, next.totalParams).catch(() => null);
        if (!cancelled) setStructures(current => ({ ...current, [next.id]: structure }));
      }
    };
    void Promise.all([worker(), worker(), worker(), worker()]);
    return () => { cancelled = true; };
  }, [candidateKey, hardware]); // eslint-disable-line react-hooks/exhaustive-deps

  return useMemo(() => {
    const fits = new Map<string, RepoFit>();
    if (!hardware || !calibration) return fits;
    for (const candidate of candidates) {
      const loading = Boolean(candidate.structure) && !(candidate.id in structures);
      const structure = structures[candidate.id] ?? null;
      const withTotals = structure && !structure.totalParams && candidate.totalParams ? { ...structure, totalParams: candidate.totalParams } : structure;
      const options = candidate.options.map(option => ({
        ...option,
        fit: estimateFit({
          backend: candidate.backend,
          weightsBytes: option.size,
          extraBytes: candidate.extraBytes,
          structure: withTotals,
          quantName: option.quantName,
          hardware,
          calibration,
        }),
      }));
      fits.set(candidate.id, { structure: withTotals, loading, options, recommended: recommend(options, speedWeight) });
    }
    return fits;
  }, [candidates, structures, hardware, calibration, speedWeight]);
}
