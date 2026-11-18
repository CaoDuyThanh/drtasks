import { statusInfo, type StatusGroup } from "@/lib/status";
import { cn } from "@/lib/utils";

// Full class names, so Tailwind sees them. The text colour is the status colour; the tint is
// 10% of it. Colour is never the only signal: every status has an icon and its text.
export const GROUP_CLASSES: Record<StatusGroup, string> = {
  todo: "text-status-todo bg-status-todo/10 border-status-todo/30",
  blocked: "text-status-blocked bg-status-blocked/10 border-status-blocked/30",
  active: "text-status-active bg-status-active/10 border-status-active/30",
  review: "text-status-review bg-status-review/10 border-status-review/30",
  stalled: "text-status-stalled bg-status-stalled/10 border-status-stalled/30",
  done: "text-status-done bg-status-done/10 border-status-done/30",
  cancelled: "text-status-cancelled bg-status-cancelled/10 border-status-cancelled/30",
};

export function StatusBadge({ status, className }: { status: string; className?: string }) {
  const { label, group, icon: Icon } = statusInfo(status);
  return (
    <span
      data-status={status}
      className={cn(
        "inline-flex items-center gap-1 whitespace-nowrap rounded-full border px-2 py-0.5 text-xs font-medium",
        GROUP_CLASSES[group],
        className,
      )}
    >
      <Icon aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
      {label}
    </span>
  );
}
