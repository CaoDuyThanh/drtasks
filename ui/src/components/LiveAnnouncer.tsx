import { useEffect, useRef, useState } from "react";
import { useChangeCount } from "@/lib/live";

/** At most one announcement in this time, however often the data changes. */
const MIN_GAP_MS = 10_000;
/** How long the message stays in the region (so the same words can be announced again). */
const SHOW_MS = 3000;

/** A polite live region for screen readers: says "Data updated" when the page changed by itself. */
export function LiveAnnouncer() {
  const changes = useChangeCount();
  const [message, setMessage] = useState("");
  const lastAt = useRef<number | null>(null);
  const clearTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useEffect(() => {
    if (changes === 0) return;
    const now = Date.now();
    if (lastAt.current !== null && now - lastAt.current < MIN_GAP_MS) return;
    lastAt.current = now;
    setMessage("Data updated");
    clearTimeout(clearTimer.current);
    clearTimer.current = setTimeout(() => setMessage(""), SHOW_MS);
  }, [changes]);

  useEffect(() => () => clearTimeout(clearTimer.current), []);

  return (
    <div role="status" aria-live="polite" aria-atomic="true" data-testid="announcer" className="sr-only">
      {message}
    </div>
  );
}
