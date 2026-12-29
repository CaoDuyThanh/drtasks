export interface QueryGroup {
  storageKey: `drtasks-${string}`;
  keys: readonly string[];
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

const groupsByPath: Record<string, QueryGroup[]> = {
  shared: [{ storageKey: "drtasks-filters", keys: ["status", "kind", "role", "agent", "issue", "tag", "q", "cancelled"] }],
  range: [{ storageKey: "drtasks-range", keys: ["range", "range_from", "range_to"] }],
};

export function queryGroupsForPath(path: string): QueryGroup[] {
  if (!["/", "/backlog", "/kanban", "/gantt", "/sessions"].includes(path)) return [];
  const groups = [...groupsByPath.range];
  if (["/backlog", "/kanban", "/gantt"].includes(path)) groups.push(...groupsByPath.shared);
  const view: Record<string, QueryGroup> = {
    "/backlog": { storageKey: "drtasks-view-backlog", keys: ["sort", "dir", "flat", "size"] },
    "/kanban": { storageKey: "drtasks-view-kanban", keys: ["lane", "empty"] },
    "/gantt": { storageKey: "drtasks-view-gantt", keys: ["zoom", "from", "to"] },
    "/": { storageKey: "drtasks-view-dashboard", keys: ["days"] },
    "/sessions": { storageKey: "drtasks-filters-sessions", keys: ["session_q", "session_role", "session_state", "session_provider", "session_account"] },
  };
  if (view[path]) groups.push(view[path]);
  return groups;
}

export function browserStorage(): StorageLike {
  return { getItem: (key) => localStorage.getItem(key), setItem: (key, value) => localStorage.setItem(key, value) };
}

function read(storage: StorageLike, group: QueryGroup): Record<string, string[]> | null {
  try {
    const raw = storage.getItem(group.storageKey);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    const result: Record<string, string[]> = {};
    for (const key of group.keys) {
      const value = (parsed as Record<string, unknown>)[key];
      result[key] = Array.isArray(value) ? value.filter((item): item is string => typeof item === "string" && item.length > 0) : [];
    }
    return result;
  } catch {
    return null;
  }
}

/** Save a whole group, including empty values so clearing the last key stays cleared. */
export function rememberGroups(params: URLSearchParams, groups: readonly QueryGroup[], storage: StorageLike): void {
  for (const group of groups) {
    const current = Object.fromEntries(group.keys.map((key) => [key, params.getAll(key)]));
    try { storage.setItem(group.storageKey, JSON.stringify(current)); } catch { /* storage is optional */ }
  }
}

/** URL presence wins for an entire group; otherwise restore that group's remembered values. */
export function restoreRememberedGroups(params: URLSearchParams, groups: readonly QueryGroup[], storage: StorageLike): URLSearchParams {
  const result = new URLSearchParams(params);
  for (const group of groups) {
    const explicit = group.keys.some((key) => params.has(key));
    if (explicit) {
      rememberGroups(params, [group], storage);
      continue;
    }
    const remembered = read(storage, group);
    if (!remembered) continue;
    for (const key of group.keys) {
      for (const value of remembered[key] ?? []) result.append(key, value);
    }
  }
  return result;
}
