import { BookOpen, Boxes, Bug, Circle, Flag, SquareCheck, type LucideIcon } from "lucide-react";

export const KINDS: { key: string; label: string; icon: LucideIcon }[] = [
  { key: "epic", label: "Epic", icon: Flag },
  { key: "feature", label: "Feature", icon: Boxes },
  { key: "story", label: "Story", icon: BookOpen },
  { key: "task", label: "Task", icon: SquareCheck },
  { key: "bug", label: "Bug", icon: Bug },
];

export function kindInfo(key: string): { key: string; label: string; icon: LucideIcon } {
  return KINDS.find((k) => k.key === key) ?? { key, label: key, icon: Circle };
}
