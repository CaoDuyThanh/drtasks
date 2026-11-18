const relative = new Intl.RelativeTimeFormat("en", { numeric: "auto" });

function dateOnly(t: number, timeZone?: string): string {
  // The Swedish locale writes dates as 2026-11-17: unambiguous, and the same everywhere.
  return new Intl.DateTimeFormat("sv-SE", { year: "numeric", month: "2-digit", day: "2-digit", timeZone }).format(t);
}

/** "just now", "5 minutes ago", "3 hours ago", "yesterday", "12 days ago", then the date. */
export function relativeTime(iso: string, now: number = Date.now(), timeZone?: string): string {
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return iso;
  const seconds = Math.floor((now - t) / 1000);
  if (seconds < 45) return "just now";
  const minutes = Math.max(1, Math.floor(seconds / 60));
  if (minutes < 60) return relative.format(-minutes, "minute");
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return relative.format(-hours, "hour");
  const days = Math.floor(hours / 24);
  if (days < 30) return relative.format(-days, "day");
  return dateOnly(t, timeZone);
}

/**
 * A moment of today as the clock shows it, `18:10`; another day adds the date, `2026-11-18 02:10`.
 * In the browser's time zone unless one is given.
 */
export function clockTime(iso: string, now: number = Date.now(), timeZone?: string): string {
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return iso;
  const time = new Intl.DateTimeFormat("sv-SE", { hour: "2-digit", minute: "2-digit", hour12: false, timeZone }).format(t);
  return dateOnly(t, timeZone) === dateOnly(now, timeZone) ? time : `${dateOnly(t, timeZone)} ${time}`;
}

/** "2026-11-17 09:03:07" in the given time zone (default: the browser's). */
export function formatAbsolute(iso: string, timeZone?: string): string {
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return iso;
  return new Intl.DateTimeFormat("sv-SE", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
    timeZone,
  }).format(t);
}
