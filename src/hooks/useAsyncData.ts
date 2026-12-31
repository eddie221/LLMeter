import { useCallback, useEffect, useRef, useState } from 'react';
import type { DependencyList } from 'react';

export function useAsyncData<T>(loader: () => Promise<T>, deps: DependencyList, enabled = true) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const latest = useRef(0);
  const reload = useCallback(async () => {
    if (!enabled) return;
    // A slow answer to an older request must not replace a newer one.
    const call = ++latest.current;
    setLoading(true);
    setError(null);
    try {
      const result = await loader();
      if (call === latest.current) setData(result);
    } catch (err) {
      if (call === latest.current) setError(String(err));
    } finally {
      if (call === latest.current) setLoading(false);
    }
    // `enabled` is a dependency so a mounted view (e.g. a closed modal) loads when it opens.
  }, [...deps, enabled]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { void reload(); }, [reload]);
  return { data, error, loading, reload, setData };
}
