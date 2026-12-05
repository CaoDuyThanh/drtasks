/**
 * Which columns the backlog table shows. A view preference kept in the browser's localStorage
 * (not in the URL, not part of the filters). Every access to the storage can fail (blocked, full,
 * private window): then the defaults are used and the choice only lasts until the page is left.
 */

export interface ColumnOption {
  id: string;
  label: string;
}

/** Every column the table can show, in table order: Project is context-defaulted; the original defaults and optional columns keep their prior order. */
export const COLUMN_OPTIONS: ColumnOption[] = [
  { id: "id", label: "ID" },
  { id: "project", label: "Project" },
  { id: "kind", label: "Kind" },
  { id: "title", label: "Title" },
  { id: "status", label: "Status" },
  { id: "points", label: "Points" },
  { id: "rating", label: "Rating" },
  { id: "role", label: "Role" },
  { id: "agent", label: "Agent" },
  { id: "holder", label: "Holder" },
  { id: "priority", label: "Priority" },
  { id: "tags", label: "Tags" },
  { id: "branch", label: "Branch" },
  { id: "reviewer", label: "Reviewer" },
  { id: "owner", label: "Owner" },
  { id: "dependencies", label: "Dependencies" },
  { id: "review_rounds", label: "Review rounds" },
  { id: "created", label: "Created" },
  { id: "updated", label: "Updated" },
  { id: "first_started", label: "First started" },
  { id: "finished", label: "Finished" },
  { id: "issue", label: "Issue" },
  { id: "tokens", label: "Tokens" },
];

const KNOWN = new Set(COLUMN_OPTIONS.map((c) => c.id));

/** What the table shows until the person chooses in a single-project view: exactly the columns it showed before Project was added. */
export const DEFAULT_COLUMNS: ReadonlySet<string> = new Set([
  "id", "kind", "title", "status", "points", "role", "agent", "holder", "priority", "tags",
]);

/** Columns that cannot be hidden: the table always has at least this one. */
export const LOCKED_COLUMNS: readonly string[] = ["title"];

export const STORAGE_KEY = "drtasks.backlog.columns";
/** The new Project column's explicit choice is separate so older saved column lists remain unchanged. */
export const PROJECT_COLUMN_STORAGE_KEY = "drtasks.backlog.projectColumn";

/** The saved columns plus the project-context default, overridden only by an explicit Project choice. */
export function resolveVisibleColumns(
  savedColumns: ReadonlySet<string>,
  allProjects: boolean,
  projectChoice: boolean | null,
): Set<string> {
  const visible = new Set(savedColumns);
  if (projectChoice ?? allProjects) visible.add("project");
  else visible.delete("project");
  return visible;
}

export function visibleCount(visible: ReadonlySet<string>): number {
  return visible.size;
}

/** The columns a stored value names: known ids only, the locked ones always. Null when it is not usable (the defaults then apply). */
export function parseColumns(raw: string | null): Set<string> | null {
  if (!raw) return null;
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return null;
  }
  const list = (value as { visible?: unknown } | null)?.visible;
  if (!Array.isArray(list)) return null;
  const known = list.filter((id): id is string => typeof id === "string" && KNOWN.has(id));
  if (known.length === 0) return null;
  return new Set([...LOCKED_COLUMNS, ...known]);
}

/** The browser's storage, or null where even looking at it throws. */
function storage(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

/** The stored choice, or the defaults. Never throws. */
export function loadColumns(): Set<string> {
  try {
    return parseColumns(storage()?.getItem(STORAGE_KEY) ?? null) ?? new Set(DEFAULT_COLUMNS);
  } catch {
    return new Set(DEFAULT_COLUMNS);
  }
}

/** Remember the choice (in table order). False when the storage refused. */
export function saveColumns(visible: ReadonlySet<string>): boolean {
  try {
    const s = storage();
    if (!s) return false;
    s.setItem(STORAGE_KEY, JSON.stringify({ visible: COLUMN_OPTIONS.filter((c) => visible.has(c.id)).map((c) => c.id) }));
    return true;
  } catch {
    return false;
  }
}

/** Forget the choice: the defaults apply again. */
export function forgetColumns(): void {
  try {
    storage()?.removeItem(STORAGE_KEY);
  } catch {
    // nothing to forget where the storage cannot be used
  }
}

/** The user's explicit Project-column choice, or null when the context default applies. */
export function loadProjectColumnChoice(): boolean | null {
  try {
    const value = storage()?.getItem(PROJECT_COLUMN_STORAGE_KEY);
    if (value === "true") return true;
    if (value === "false") return false;
    return null;
  } catch {
    return null;
  }
}

/** Remember the user's explicit Project-column choice. False when storage refused the write. */
export function saveProjectColumnChoice(visible: boolean): boolean {
  try {
    const s = storage();
    if (!s) return false;
    s.setItem(PROJECT_COLUMN_STORAGE_KEY, String(visible));
    return true;
  } catch {
    return false;
  }
}

/** Forget the explicit Project choice so All projects / one project selects the default again. */
export function forgetProjectColumnChoice(): void {
  try {
    storage()?.removeItem(PROJECT_COLUMN_STORAGE_KEY);
  } catch {
    // nothing to forget where the storage cannot be used
  }
}
