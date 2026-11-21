import { useCallback, useEffect, useRef, useState } from "react";
import { useLocation, useSearchParams } from "react-router-dom";

const KEY = "drtasks-project";

/** The project the person chose last ("" = all projects), or null when nothing is remembered. */
export function storedProject(): string | null {
  try {
    return localStorage.getItem(KEY);
  } catch {
    return null; // storage can be missing or throw (private window, blocked site data)
  }
}

function saveProject(project: string) {
  try {
    localStorage.setItem(KEY, project);
  } catch {
    /* the choice then only lasts for this page */
  }
}

/** The pages that have the project as a filter in their URL. */
const FILTER_PAGES = ["/", "/backlog", "/kanban", "/gantt", "/sessions", "/dashboard"];

/**
 * The project the person is looking at. It is the `project` in the URL; the choice is remembered
 * in localStorage. On a fresh load of the backlog or the board without a project in the URL the
 * remembered one is put into the URL, so the page and the header totals agree; the other pages
 * only use it for the header.
 */
export function useProjectSelection(): { project: string | undefined; select: (project: string) => void } {
  const [params, setParams] = useSearchParams();
  const { pathname } = useLocation();
  const urlProject = params.get("project");
  const filterPage = FILTER_PAGES.includes(pathname);

  const initial = useRef(storedProject());
  const [stored, setStored] = useState(initial.current);
  const first = useRef(true);

  const write = useCallback((project: string) => {
    saveProject(project);
    setStored(project);
  }, []);

  useEffect(() => {
    if (!filterPage) return;
    if (first.current) {
      first.current = false;
      if (!urlProject && initial.current) {
        const remembered = initial.current;
        setParams(
          (prev) => {
            const next = new URLSearchParams(prev);
            next.set("project", remembered);
            return next;
          },
          { replace: true },
        );
        return; // the URL changes now and this effect runs again with the project in it
      }
    }
    write(urlProject ?? "");
  }, [filterPage, urlProject, setParams, write]);

  const select = useCallback(
    (project: string) => {
      write(project);
      setParams((prev) => {
        const next = new URLSearchParams(prev);
        if (project) next.set("project", project);
        else next.delete("project");
        return next;
      });
    },
    [setParams, write],
  );

  const project = urlProject ?? (filterPage ? null : stored);
  return { project: project || undefined, select };
}

/** The items of one project; with no project (undefined or "") all of them. The one place that filters by project. */
export function ofProject<T extends { project: string }>(items: T[], project: string | undefined): T[] {
  return project ? items.filter((item) => item.project === project) : items;
}

/**
 * The project the page shows, read-only: the same value `useProjectSelection` gives, for components
 * that only follow the selection (the sessions panel). Undefined means all projects.
 */
export function useSelectedProject(): string | undefined {
  const [params] = useSearchParams();
  const { pathname } = useLocation();
  const urlProject = params.get("project");
  const project = urlProject ?? (FILTER_PAGES.includes(pathname) ? null : storedProject());
  return project || undefined;
}
