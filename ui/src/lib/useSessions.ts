import { useQuery } from "@tanstack/react-query";
import { fetchHeldSince, fetchPings, fetchSessions, fetchTasks } from "@/lib/api";

/**
 * The server announces on `/ui/events` when a session connects or disconnects (so it goes
 * listening or idle), and the hold times and pings change only through events that are announced
 * too, so these queries are refreshed on every change event like all the others.
 *
 * One slow poll remains, for `last_seen` only: a session that holds a connection open is "seen"
 * every few seconds without any event, so the time fetched at the last event would grow stale.
 * It is a minute, the same size as the smallest step of the relative time ("1 minute ago"), and the
 * browser pauses it while the tab is hidden.
 */
const LAST_SEEN_POLL_MS = 60_000;

/** What the sessions page and the sessions panel show: the sessions, the items (titles, roles) and since when each is held. */
export function useSessionsData() {
  const sessions = useQuery({ queryKey: ["sessions"], queryFn: ({ signal }) => fetchSessions(signal), refetchInterval: LAST_SEEN_POLL_MS });
  const tasks = useQuery({ queryKey: ["tasks"], queryFn: ({ signal }) => fetchTasks(signal) });
  const heldSince = useQuery({ queryKey: ["held-since"], queryFn: ({ signal }) => fetchHeldSince(signal) });
  const pings = useQuery({ queryKey: ["pings"], queryFn: ({ signal }) => fetchPings(signal) });
  return { sessions, tasks, heldSince, pings };
}
