import type { Session } from "@/lib/api";
import { sessionProvider } from "@/lib/provider";

export interface SessionFilters {
  q: string;
  project: string;
  role: string;
  state: string;
  provider: "" | "claude" | "codex";
  account: string;
}

export const EMPTY_SESSION_FILTERS: SessionFilters = { q: "", project: "", role: "", state: "", provider: "", account: "" };

const KEYS = {
  q: "session_q",
  role: "session_role",
  state: "session_state",
  provider: "session_provider",
  account: "session_account",
} as const;

export function parseSessionFilters(params: URLSearchParams): SessionFilters {
  const provider = params.get(KEYS.provider);
  return {
    q: params.get(KEYS.q) ?? "",
    project: params.get("project") ?? "",
    role: params.get(KEYS.role) ?? "",
    state: params.get(KEYS.state) ?? "",
    provider: provider === "claude" || provider === "codex" ? provider : "",
    account: params.get(KEYS.account) ?? "",
  };
}

export function sessionFiltersToParams(filters: SessionFilters): URLSearchParams {
  const params = new URLSearchParams();
  if (filters.project) params.set("project", filters.project);
  if (filters.q) params.set(KEYS.q, filters.q);
  if (filters.role) params.set(KEYS.role, filters.role);
  if (filters.state) params.set(KEYS.state, filters.state);
  if (filters.provider) params.set(KEYS.provider, filters.provider);
  if (filters.account) params.set(KEYS.account, filters.account);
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
  return Object.values(filters).some((value) => value !== "");
}

export function matchesSessionFilters(session: Session, filters: SessionFilters): boolean {
  if (filters.project && session.project !== filters.project) return false;
  if (filters.role && session.role !== filters.role) return false;
  if (filters.state && session.state !== filters.state) return false;
  if (filters.provider) {
    const provider = sessionProvider(session);
    if (filters.provider === "claude" && provider !== "anthropic") return false;
    if (filters.provider === "codex" && provider !== "openai") return false;
  }
  if (filters.account && session.account?.label !== filters.account) return false;
  const q = filters.q.trim().toLowerCase();
  if (q && ![session.name, session.display_name ?? "", session.model ?? ""].some((value) => value.toLowerCase().includes(q))) return false;
  return true;
}
