import type { DashboardData } from "@/lib/api";
import { statusInfo, type StatusGroup } from "@/lib/status";
import type { LucideIcon } from "lucide-react";

/** The statuses the dashboard counts, in the order of an item's life (cancelled is left out). */
export const COUNTED_STATUSES = ["backlog", "todo", "blocked", "in_progress", "in_review", "done"] as const;

export interface StatusRow {
  key: string;
  label: string;
  group: StatusGroup;
  icon: LucideIcon;
  count: number;
  /** The bar's length in percent of the largest count (0 when every count is 0). */
  width: number;
}

/** One row per counted status: its count and a bar scaled to the largest of them. */
export function statusRows(counts: Record<string, number>): StatusRow[] {
  const values = COUNTED_STATUSES.map((key) => counts[key] ?? 0);
  const largest = Math.max(0, ...values);
  return COUNTED_STATUSES.map((key, i) => {
    const info = statusInfo(key);
    const count = values[i];
    return { key, label: info.label, group: info.group, icon: info.icon, count, width: largest > 0 ? Math.round((count / largest) * 100) : 0 };
  });
}

/** An age in words: "under a minute", "12 minutes", "1 hour", "3 days". `null` when it is not known. */
export function formatAge(secs: number | null): string | null {
  if (secs === null || !Number.isFinite(secs)) return null;
  if (secs < 60) return "under a minute";
  const minutes = Math.floor(secs / 60);
  if (minutes < 60) return minutes === 1 ? "1 minute" : `${minutes} minutes`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return hours === 1 ? "1 hour" : `${hours} hours`;
  const days = Math.floor(hours / 24);
  return days === 1 ? "1 day" : `${days} days`;
}

/** How many things need attention in all: the number on the section's heading. */
export function attentionTotal(a: DashboardData["attention"]): number {
  return a.reviews_waiting.length + a.blocked.length + a.stalled.length + a.limited.length;
}

/** The reason a review waits, in words (the API's `waiting.reason`); unknown reasons are shown as they are. */
export function reviewReasonText(reason: string | null): string {
  switch (reason) {
    case "no_reviewer_connected":
      return "no reviewer connected";
    case "all_reviewers_busy":
      return "every reviewer is busy";
    case "pinned_not_connected":
      return "the pinned reviewer is not connected";
    case "pinned_busy":
      return "the pinned reviewer is busy";
    case "only_implementer":
      return "only the implementer could review it";
    case null:
      return "waiting for a reviewer";
    default:
      return reason;
  }
}

/** Why an item waits on a limited agent, in words. */
export function limitedReasonText(reason: string): string {
  switch (reason) {
    case "limited":
      return "every session that could take it has reached its usage limit";
    case "pinned_limited":
      return "its pinned agent has reached its usage limit";
    case "paused":
      return "paused: its holder has reached its usage limit";
    default:
      return reason;
  }
}
