import { useState } from 'react';
import { filterRows, paginateRows } from '../lib/pagination';

export type TableFilterOption = { value: string; label: string };

/**
 * A pick-one column filter (Role, Enabled, User, Model…).
 *
 * `value` returns the row's value for this column. Leave `options` out to offer
 * every distinct value found in the rows, sorted, with the value as its label.
 */
export type TableFilter<T> = {
  key: string;
  label: string;
  value: (row: T) => string | null | undefined;
  options?: TableFilterOption[];
  /** Placeholder when nothing is picked. Defaults to "All". */
  allLabel?: string;
};

/** What <TableControls /> needs to draw one filter. */
export type TableFilterControl = { key: string; label: string; options: TableFilterOption[]; value: string | null; allLabel: string };

type Options<T> = {
  /** Rows per page to start with. Defaults to 25. */
  defaultShown?: string;
  filters?: Array<TableFilter<T> | false | null | undefined>;
};

function distinctOptions<T>(rows: T[], value: (row: T) => string | null | undefined): TableFilterOption[] {
  const values = new Set<string>();
  for (const row of rows) {
    const v = value(row);
    if (v) values.add(v);
  }
  return [...values].sort((a, b) => a.localeCompare(b)).map(v => ({ value: v, label: v }));
}

/**
 * Client-side filters, search and pagination for a table.
 *
 * `searchText` returns the text a row is matched against (case-insensitive,
 * every whitespace-separated term must match). Leave it out for tables that
 * search on the server; their rows are only filtered and paginated.
 *
 * Spread `table.controls` onto <TableControls /> and render `table.rows`.
 */
export function useTableState<T>(items: T[] | null | undefined, searchText?: (item: T) => string, options: Options<T> = {}) {
  const { defaultShown = '25' } = options;
  const filters = (options.filters ?? []).filter((f): f is TableFilter<T> => Boolean(f));
  const [search, setSearchState] = useState('');
  const [shown, setShownState] = useState(defaultShown);
  const [page, setPage] = useState(0);
  const [picked, setPicked] = useState<Record<string, string | null>>({});
  const all = items ?? [];

  const activeFilters = filters.filter(f => picked[f.key] != null);
  const filtered = activeFilters.length
    ? all.filter(row => activeFilters.every(f => f.value(row) === picked[f.key]))
    : all;
  const matched = searchText ? filterRows(filtered, search, searchText) : filtered;
  const paged = paginateRows(matched, page, shown);

  const setSearch = (value: string) => { setSearchState(value); setPage(0); };
  const setShown = (value: string) => { setShownState(value); setPage(0); };
  const setFilter = (key: string, value: string | null) => { setPicked(current => ({ ...current, [key]: value })); setPage(0); };
  const clearAll = () => { setPicked({}); setSearchState(''); setPage(0); };

  const filterControls: TableFilterControl[] = filters.map(f => {
    const value = picked[f.key] ?? null;
    const opts = f.options ?? distinctOptions(all, f.value);
    // Keep the picked value selectable even when no row has it any more.
    const withPicked = value && !opts.some(o => o.value === value) ? [...opts, { value, label: value }] : opts;
    return { key: f.key, label: f.label, options: withPicked, value, allLabel: f.allLabel ?? 'All' };
  });
  const filtersActive = activeFilters.length > 0;
  const searchActive = Boolean(searchText && search.trim());

  return {
    rows: paged.rows,
    total: all.length,
    matched: matched.length,
    search,
    filtersActive,
    /** True when a search or filter is active and nothing matched, while the table itself has rows. */
    noMatches: (searchActive || filtersActive) && matched.length === 0 && all.length > 0,
    controls: {
      shown,
      onShownChange: setShown,
      page: paged.page,
      totalPages: paged.totalPages,
      onPageChange: setPage,
      search,
      onSearchChange: searchText ? setSearch : undefined,
      filters: filterControls,
      onFilterChange: setFilter,
      onClearFilters: filtersActive || searchActive ? clearAll : undefined,
      total: all.length,
      matched: matched.length,
    },
  };
}
