import type { Waiting } from "@/lib/api";
import { clockTime } from "@/lib/time";

/**
 * The sentence for a queued item that cannot be handed out right now (the server computes the
 * reason; the times arrive as UTC and are shown in the browser's time zone). Plain text.
 */
export function waitingSentence(w: Waiting, now: number = Date.now(), timeZone?: string): string {
  const at = (iso?: string | null) => (iso ? clockTime(iso, now, timeZone) : "an unknown time");
  switch (w.reason) {
    case "limited":
      return `Waiting: every ${w.role} session is limited, first reset ${at(w.first_reset)}`;
    case "not_listening":
      return `Waiting: no ${w.role} session is listening`;
    case "pinned_limited":
      return `Waiting: pinned to ${w.agent ?? "a session"}, which is limited until ${at(w.first_reset)}${
        w.pin_drops_at ? `; the pin is dropped at ${at(w.pin_drops_at)}` : ""
      }`;
    case "pinned_not_listening":
      return `Waiting: pinned to ${w.agent ?? "a session"}, which is not listening`;
    default:
      return `Waiting: ${w.reason.replace(/_/g, " ")}`;
  }
}

/** `Paused by limit until 18:10`. */
export function pausedSentence(until: string, now: number = Date.now(), timeZone?: string): string {
  return `Paused by limit until ${clockTime(until, now, timeZone)}`;
}

/** `Limit reached, resets 18:10`. */
export function limitedSentence(until: string, now: number = Date.now(), timeZone?: string): string {
  return `Limit reached, resets ${clockTime(until, now, timeZone)}`;
}
