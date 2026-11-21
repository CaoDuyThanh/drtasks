import type { Session } from "@/lib/api";
import { sessionProvider } from "@/lib/provider";

export interface SessionFilters {
  q: string;
  /** The shared header selection: empty means all projects. */
  project: string;
  role: string[];
  state: string[];
  provider: ("claude" | "codex")[];
  account: string[];
}

export const EMPTY_SESSION_FILTERS: SessionFilters = { q: "", project: "", role: [], state: [], provider: [], account: [] };

const KEYS = {
  q: "session_q",
  role: "session_role",
  state: "session_state",
  provider: "session_provider",
  account: "session_account",
} as const;

export function parseSessionFilters(params: URLSearchParams): SessionFilters {
  const values = (key: string) => [...new Set(params.getAll(key).filter((value) => value !== ""))];
  return {
    q: params.get(KEYS.q) ?? "",
    project: params.get("project") ?? "",
    role: values(KEYS.role),
    state: values(KEYS.state),
    provider: values(KEYS.provider).filter((value): value is "claude" | "codex" => value === "claude" || value === "codex"),
    account: values(KEYS.account),
  };
}

export function sessionFiltersToParams(filters: SessionFilters): URLSearchParams {
  const params = new URLSearchParams();
  if (filters.project) params.set("project", filters.project);
  if (filters.q) params.set(KEYS.q, filters.q);
  for (const value of filters.role) params.append(KEYS.role, value);
  for (const value of filters.state) params.append(KEYS.state, value);
  for (const value of filters.provider) params.append(KEYS.provider, value);
  for (const value of filters.account) params.append(KEYS.account, value);
  return params;
}

export function withSessionFilters(base: URLSearchParams, filters: SessionFilters): URLSearchParams {
  const next = new URLSearchParams(base);
  next.delete("project");
  for (const key of Object.values(KEYS)) next.delete(key);
  for (const [key, value] of sessionFiltersToParams(filters)) next.append(key, value);
  return next;
}

export function hasSessionFilters(filters: SessionFilters): boolean {
  return !!filters.q.trim() || filters.role.length > 0 || filters.state.length > 0 || filters.provider.length > 0 || filters.account.length > 0;
}

export function matchesSessionFilters(session: Session, filters: SessionFilters): boolean {
  if (filters.project && session.project !== filters.project) return false;
  if (filters.role.length && !filters.role.includes(session.role)) return false;
  if (filters.state.length && !filters.state.includes(session.state)) return false;
  if (filters.provider.length) {
    const provider = sessionProvider(session);
    if (!filters.provider.some((selected) => (selected === "claude" && provider === "anthropic") || (selected === "codex" && provider === "openai"))) return false;
  }
  if (filters.account.length && !filters.account.includes(session.account?.label ?? "")) return false;
  const q = filters.q.trim().toLowerCase();
  if (q && ![session.name, session.display_name ?? "", session.model ?? ""].some((value) => value.toLowerCase().includes(q))) return false;
  return true;
}
