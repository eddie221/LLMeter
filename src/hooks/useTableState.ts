import { useState } from 'react';
import { filterRows, paginateRows } from '../lib/pagination';

/**
 * Client-side search + pagination state for a table.
 *
 * `searchText` returns the text a row is matched against (case-insensitive,
 * every whitespace-separated term must match). Leave it out for tables that
 * search on the server; their rows are only paginated.
 *
 * Spread `table.controls` onto <TableControls /> and render `table.rows`.
 */
export function useTableState<T>(items: T[] | null | undefined, searchText?: (item: T) => string, defaultShown = '25') {
  const [search, setSearchState] = useState('');
  const [shown, setShownState] = useState(defaultShown);
  const [page, setPage] = useState(0);
  const all = items ?? [];
  const matched = searchText ? filterRows(all, search, searchText) : all;
  const paged = paginateRows(matched, page, shown);
  const setSearch = (value: string) => { setSearchState(value); setPage(0); };
  const setShown = (value: string) => { setShownState(value); setPage(0); };

  return {
    rows: paged.rows,
    total: all.length,
    matched: matched.length,
    search,
    /** True when a search is active and nothing matched, while the table itself has rows. */
    noMatches: Boolean(search.trim()) && matched.length === 0 && all.length > 0,
    controls: {
      shown,
      onShownChange: setShown,
      page: paged.page,
      totalPages: paged.totalPages,
      onPageChange: setPage,
      search,
      onSearchChange: setSearch,
      total: all.length,
      matched: matched.length,
    },
  };
}
