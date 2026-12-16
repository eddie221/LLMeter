export function paginateRows<T>(items: T[], page: number, pageSize: string) {
  const size = Number(pageSize) || 25;
  const totalPages = Math.max(1, Math.ceil(items.length / size));
  const safePage = Math.min(Math.max(page, 0), totalPages - 1);
  const start = safePage * size;
  return { rows: items.slice(start, start + size), page: safePage, totalPages };
}

/** Keeps rows whose text contains every whitespace-separated term of `query` (case-insensitive). */
export function filterRows<T>(items: T[], query: string, searchText: (item: T) => string) {
  const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) return items;
  return items.filter((item) => {
    const text = searchText(item).toLowerCase();
    return terms.every((term) => text.includes(term));
  });
}
