import { Paperclip } from "lucide-react";
import type { Task } from "@/lib/api";
import { cn } from "@/lib/utils";

/**
 * A small paperclip with the number of files attached to an item (nothing for an item without
 * any). The icon and the number are decoration; the text alternative says "3 attachments".
 */
export function AttachmentCount({ item, className }: { item: Pick<Task, "attachments">; className?: string }) {
  const n = item.attachments?.length ?? 0;
  if (n === 0) return null;
  return (
    <span data-testid="attachment-count" className={cn("inline-flex shrink-0 items-center gap-0.5 whitespace-nowrap text-xs text-muted-foreground", className)}>
      <Paperclip aria-hidden="true" className="h-3 w-3" />
      <span aria-hidden="true" className="tabular-nums">
        {n}
      </span>
      <span className="sr-only">{n === 1 ? "1 attachment" : `${n} attachments`}</span>
    </span>
  );
}
