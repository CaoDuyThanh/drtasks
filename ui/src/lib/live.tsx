import { useQueryClient } from "@tanstack/react-query";
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";

export type Connection = "connecting" | "live" | "reconnecting";

/** How long to wait before the next attempt after `attempt` failed ones: 1 s, 2 s, 4 s ... 30 s. */
export function backoffDelay(attempt: number): number {
  return Math.min(30_000, 1000 * 2 ** attempt);
}

/** A tab that was hidden for longer than this refetches everything when it comes back. */
const AWAY_REFETCH_MS = 30_000;

interface LiveValue {
  state: Connection;
  /** Failed attempts in a row (0 while connected). */
  attempt: number;
  /** How many `change` events have arrived; for the "data updated" announcement. */
  changes: number;
}

const LiveContext = createContext<LiveValue>({ state: "connecting", attempt: 0, changes: 0 });

/** State of the change stream; read it anywhere below `LiveProvider`. */
export function useConnection(): Connection {
  return useContext(LiveContext).state;
}

export function useConnectionInfo(): { state: Connection; attempt: number } {
  const { state, attempt } = useContext(LiveContext);
  return { state, attempt };
}

export function useChangeCount(): number {
  return useContext(LiveContext).changes;
}

/**
 * Follows the server's change stream (`/ui/events`) for the whole app: one connection, and every
 * query is refetched when something changed.
 *
 * When the stream breaks it is closed and opened again after a growing wait (`backoffDelay`),
 * instead of leaving that to the browser. A `hello` after a drop refetches everything (changes may
 * have been missed). A tab that was hidden for more than 30 s refetches when it is shown again, and
 * both that and the browser coming back online reconnect at once instead of waiting.
 */
export function LiveProvider({ children, url = "/ui/events" }: { children: ReactNode; url?: string }) {
  const client = useQueryClient();
  const [state, setState] = useState<Connection>("connecting");
  const [attempt, setAttempt] = useState(0);
  const [changes, setChanges] = useState(0);

  useEffect(() => {
    let source: EventSource | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let failures = 0;
    let dropped = false;
    let hiddenAt: number | null = null;
    let disposed = false;
    const refetch = () => void client.invalidateQueries();

    const connect = () => {
      timer = null;
      if (disposed) return;
      const s = new EventSource(url);
      source = s;
      s.onopen = () => setState("live");
      s.onerror = () => {
        if (source !== s) return;
        s.close();
        source = null;
        dropped = true;
        failures += 1;
        setState("reconnecting");
        setAttempt(failures);
        timer = setTimeout(connect, backoffDelay(failures - 1));
      };
      s.addEventListener("hello", () => {
        failures = 0;
        setAttempt(0);
        setState("live");
        if (dropped) refetch();
        dropped = false;
      });
      s.addEventListener("change", () => {
        refetch();
        setChanges((n) => n + 1);
      });
    };

    /** Skip the rest of the wait, if we are waiting. */
    const reconnectNow = () => {
      if (timer === null) return;
      clearTimeout(timer);
      connect();
    };

    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        hiddenAt = Date.now();
        return;
      }
      const away = hiddenAt === null ? 0 : Date.now() - hiddenAt;
      hiddenAt = null;
      if (away > AWAY_REFETCH_MS) refetch();
      reconnectNow();
    };

    connect();
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("online", reconnectNow);
    return () => {
      disposed = true;
      if (timer !== null) clearTimeout(timer);
      source?.close();
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("online", reconnectNow);
    };
  }, [client, url]);

  const value = useMemo(() => ({ state, attempt, changes }), [state, attempt, changes]);
  return <LiveContext.Provider value={value}>{children}</LiveContext.Provider>;
}
