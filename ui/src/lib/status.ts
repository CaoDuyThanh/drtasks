import {
  Ban,
  Inbox,
  CircleCheck,
  CircleX,
  CircleDashed,
  CircleHelp,
  Eye,
  LoaderCircle,
  ScanSearch,
  TriangleAlert,
  type LucideIcon,
} from "lucide-react";

/** Colour groups: each is a CSS variable pair in index.css (`--status-<group>`). */
export type StatusGroup = "todo" | "blocked" | "active" | "review" | "stalled" | "done" | "cancelled";

export interface StatusInfo {
  key: string;
  label: string;
  group: StatusGroup;
  icon: LucideIcon;
}

/** Every status the API can return, in the order of an item's life. */
export const STATUSES: StatusInfo[] = [
  { key: "backlog", label: "Backlog", group: "todo", icon: Inbox },
  { key: "todo", label: "To do", group: "todo", icon: CircleDashed },
  { key: "blocked", label: "Blocked", group: "blocked", icon: Ban },
  { key: "in_progress", label: "In progress", group: "active", icon: LoaderCircle },
  { key: "stalled", label: "Stalled", group: "stalled", icon: TriangleAlert },
  { key: "in_review", label: "In review", group: "review", icon: Eye },
  { key: "reviewing", label: "Reviewing", group: "review", icon: ScanSearch },
  { key: "done", label: "Done", group: "done", icon: CircleCheck },
  { key: "cancelled", label: "Cancelled", group: "cancelled", icon: CircleX },
];

/** What a status this UI does not know (yet) looks like: neutral, with its raw text. */
export const UNKNOWN_STATUS: Omit<StatusInfo, "key" | "label"> = { group: "todo", icon: CircleHelp };

export function statusInfo(key: string): StatusInfo {
  return STATUSES.find((s) => s.key === key) ?? { key, label: key, ...UNKNOWN_STATUS };
}
