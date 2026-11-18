/** Paging of the backlog table: pure helpers; the page and the size live in the URL (`page`, `size`). */

export const PAGE_SIZES = [25, 50, 100] as const;
export const DEFAULT_PAGE_SIZE = 50;

/** One of `PAGE_SIZES`, else the default. */
export function parsePageSize(raw: string | null): number {
  const n = /^\d+$/.test(raw ?? "") ? Number(raw) : Number.NaN;
  return (PAGE_SIZES as readonly number[]).includes(n) ? n : DEFAULT_PAGE_SIZE;
}

/** A page number as the URL has it: a positive whole number (not checked against the last page), else 1. */
export function parsePage(raw: string | null): number {
  if (!/^\d+$/.test(raw ?? "")) return 1;
  const n = Number(raw);
  return Number.isSafeInteger(n) && n >= 1 ? n : 1;
}

/** How many pages `rows` rows make: at least one, also for nothing to show. */
export function pageCount(rows: number, size: number): number {
  return Math.max(1, Math.ceil(rows / size));
}

/** The nearest page that exists. */
export function clampPage(page: number, pages: number): number {
  return Math.min(Math.max(1, page), pages);
}

/** The rows on a page, numbered from 1 and including both ends; `{ from: 0, to: 0 }` when there are none. */
export function pageRange(page: number, size: number, rows: number): { from: number; to: number } {
  if (rows === 0) return { from: 0, to: 0 };
  return { from: (page - 1) * size + 1, to: Math.min(page * size, rows) };
}

/** The page that holds row number `row` (from 1). */
export function pageForRow(row: number, size: number): number {
  return Math.max(1, Math.ceil(row / size));
}

/** The URL parameters for a page and a size; null removes a parameter, and the defaults are left out. */
export function pagingParams(page: number, size: number): { page: string | null; size: string | null } {
  return { page: page <= 1 ? null : String(page), size: size === DEFAULT_PAGE_SIZE ? null : String(size) };
}
