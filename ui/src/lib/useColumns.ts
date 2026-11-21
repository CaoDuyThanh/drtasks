import { useCallback, useMemo, useState } from "react";
import { DEFAULT_COLUMNS, forgetColumns, forgetProjectColumnChoice, loadColumns, loadProjectColumnChoice, LOCKED_COLUMNS, resolveVisibleColumns, saveColumns, saveProjectColumnChoice } from "@/lib/columns";

/** The visible columns of the backlog table: remembered in the browser, with the Title always on. */
export function useColumns(allProjects: boolean) {
  const [savedColumns, setSavedColumns] = useState<ReadonlySet<string>>(() => loadColumns());
  const [projectChoice, setProjectChoice] = useState<boolean | null>(() => loadProjectColumnChoice());
  const visible = useMemo(
    () => resolveVisibleColumns(savedColumns, allProjects, projectChoice),
    [savedColumns, allProjects, projectChoice],
  );

  const toggle = useCallback((id: string) => {
    if (LOCKED_COLUMNS.includes(id)) return;
    if (id === "project") {
      const next = !visible.has("project");
      saveProjectColumnChoice(next);
      setProjectChoice(next);
      return;
    }
    setSavedColumns((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      saveColumns(next); // a refusal (storage blocked or full) only means it is not remembered
      return next;
    });
  }, [visible]);

  const reset = useCallback(() => {
    forgetColumns();
    forgetProjectColumnChoice();
    setSavedColumns(new Set(DEFAULT_COLUMNS));
    setProjectChoice(null);
  }, []);

  return { visible, toggle, reset };
}
