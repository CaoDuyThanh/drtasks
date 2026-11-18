import { formatAbsolute, relativeTime } from "@/lib/time";
import { useNow } from "@/lib/useNow";

/** "3 minutes ago", kept up to date; the exact time is the tooltip. */
export function RelativeTime({ iso, prefix = "", className }: { iso: string; prefix?: string; className?: string }) {
  const now = useNow(10_000);
  return (
    <time dateTime={iso} title={formatAbsolute(iso)} className={className}>
      {prefix}
      {relativeTime(iso, now)}
    </time>
  );
}
