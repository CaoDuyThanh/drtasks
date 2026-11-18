import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { fetchSearch, type SearchHit, type SearchResult } from "@/lib/api";
import { useDebounced } from "@/lib/useDebounced";

/** What the server calls the fields of an item, as a person says them. */
export const FIELD_LABELS: Record<string, string> = {
  title: "title",
  description: "description",
  acceptance: "acceptance criteria",
  feedback: "feedback",
  review: "review comment",
  cancel: "cancel reason",
  note: "note",
  progress: "progress note",
  issue: "issue link",
};

export const fieldLabel = (field: string): string => FIELD_LABELS[field] ?? field;

/** "Matched in description: …move the [database] to…" for a hit whose match is not in the title, else null. */
export function matchLine(hit: SearchHit | undefined): string | null {
  if (!hit || !hit.field || hit.field === "title" || !hit.excerpt) return null;
  return `Matched in ${fieldLabel(hit.field)}: ${hit.excerpt}`;
}

export interface Search {
  /** The hits by item id; null while there is nothing to go by (no text, the answer is on its way, or it failed): the page then matches titles. */
  hits: ReadonlyMap<string, SearchHit> | null;
  result: SearchResult | null;
}

/**
 * The search box searches everything written about an item, not only the titles: this asks the
 * server (after a short pause in typing) and keeps the previous answer until the next one is in.
 * Whatever is not known yet, the page falls back to the titles.
 */
export function useSearch(q: string): Search {
  const text = useDebounced(q.trim(), 250);
  const query = useQuery({
    queryKey: ["search", text],
    queryFn: ({ signal }) => fetchSearch(text, signal),
    enabled: text !== "",
    placeholderData: keepPreviousData,
    retry: false,
  });
  if (q.trim() === "" || !query.data) return { hits: null, result: null };
  return { hits: new Map(query.data.hits.map((h) => [h.id, h])), result: query.data };
}
