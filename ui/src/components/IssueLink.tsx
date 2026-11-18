import type { Task } from "@/lib/api";
import { isWebLink, issueText } from "@/lib/issue";
import { cn } from "@/lib/utils";

/**
 * The issue of an item: the label as a link to the outside tracker (a new tab, with the full URL as
 * its title) when the value is an http or https link, plain text otherwise. The label is text:
 * never markdown, never markup. The click does not reach the row or the card around it, so it
 * opens the issue and not the task.
 */
export function IssueLink({ item, className }: { item: Pick<Task, "issue" | "issue_label">; className?: string }) {
  const text = issueText(item);
  if (!item.issue || !text) return null;
  if (!isWebLink(item.issue)) {
    return (
      <span data-testid="issue" className={cn("break-all", className)}>
        {text}
      </span>
    );
  }
  return (
    <a
      data-testid="issue"
      href={item.issue}
      target="_blank"
      rel="noopener noreferrer"
      title={item.issue}
      onClick={(e) => e.stopPropagation()}
      className={cn("rounded-sm underline underline-offset-2 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring", className)}
    >
      {text}
    </a>
  );
}
