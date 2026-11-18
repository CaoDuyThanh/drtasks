import { GROUP_CLASSES } from "@/components/StatusBadge";
import { sessionStateInfo } from "@/lib/sessions";
import { cn } from "@/lib/utils";

/** The state of a session as text with an icon (colour is never the only signal). */
export function SessionChip({ state, className }: { state: string; className?: string }) {
  const { label, group, icon: Icon } = sessionStateInfo(state);
  return (
    <span
      data-state={state}
      className={cn("inline-flex items-center gap-1 whitespace-nowrap rounded-full border px-2 py-0.5 text-xs font-medium", GROUP_CLASSES[group], className)}
    >
      <Icon aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
      {label}
    </span>
  );
}
