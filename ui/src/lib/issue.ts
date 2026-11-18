import type { Task } from "@/lib/api";

/**
 * Whether `value` may be made a link: an absolute http or https URL without a user name or a
 * password. The server only stores such links, but a value of any other kind (`javascript:`,
 * `data:`, `file:`) must never become an `href` here, whatever the payload says.
 */
export function isWebLink(value: string | null | undefined): boolean {
  if (!value) return false;
  try {
    const url = new URL(value);
    return (url.protocol === "https:" || url.protocol === "http:") && url.username === "" && url.password === "";
  } catch {
    return false;
  }
}

/** What to show for the issue of an item: the label the server made, else the link itself. Plain text. */
export const issueText = (t: Pick<Task, "issue" | "issue_label">): string | null => t.issue_label || t.issue || null;
