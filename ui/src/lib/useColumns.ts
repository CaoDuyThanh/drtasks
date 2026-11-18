import { useCallback, useState } from "react";
import { DEFAULT_COLUMNS, forgetColumns, loadColumns, LOCKED_COLUMNS, saveColumns } from "@/lib/columns";

/** The visible columns of the backlog table: remembered in the browser, with the Title always on. */
export function useColumns() {
  const [visible, setVisible] = useState<ReadonlySet<string>>(() => loadColumns());

  const toggle = useCallback((id: string) => {
    if (LOCKED_COLUMNS.includes(id)) return;
    setVisible((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      saveColumns(next); // a refusal (storage blocked or full) only means it is not remembered
      return next;
    });
  }, []);

  const reset = useCallback(() => {
    forgetColumns();
    setVisible(new Set(DEFAULT_COLUMNS));
  }, []);

  return { visible, toggle, reset };
}
