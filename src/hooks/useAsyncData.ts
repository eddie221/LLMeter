import { useCallback, useEffect, useState } from 'react';
import type { DependencyList } from 'react';

export function useAsyncData<T>(loader: () => Promise<T>, deps: DependencyList, enabled = true) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const reload = useCallback(async () => {
    if (!enabled) return;
    setLoading(true);
    setError(null);
    try {
      setData(await loader());
    } catch (err) {
      setError(String(err));
    } finally {
      setLoading(false);
    }
    // `enabled` is a dependency so a mounted view (e.g. a closed modal) loads when it opens.
  }, [...deps, enabled]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { void reload(); }, [reload]);
  return { data, error, loading, reload, setData };
}
