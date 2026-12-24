import type { Task } from "@/lib/api";

type TaggedItem = Pick<Task, "project" | "tags" | "created_at">;

interface TagStats {
  count: number;
  newest: number;
}

const byName = (left: string, right: string) => left.localeCompare(right);

function tagStats(tasks: readonly TaggedItem[], project: string): Map<string, TagStats> {
  const stats = new Map<string, TagStats>();
  for (const task of tasks) {
    if (project && task.project !== project) continue;
    const createdAt = task.created_at ? Date.parse(task.created_at) : Number.NEGATIVE_INFINITY;
    const newest = Number.isNaN(createdAt) ? Number.NEGATIVE_INFINITY : createdAt;
    for (const tag of new Set(task.tags)) {
      const current = stats.get(tag);
      if (current) {
        current.count += 1;
        current.newest = Math.max(current.newest, newest);
      } else {
        stats.set(tag, { count: 1, newest });
      }
    }
  }
  return stats;
}

/** Every tag on items in the selected project, or every tag when no project is selected. */
export function tagsForProject(tasks: readonly TaggedItem[], project = ""): string[] {
  return [...tagStats(tasks, project).keys()].sort(byName);
}

/** The six most-used tags, then four newest from the rest, returned alphabetically. */
export function chooseTagShortlist(tasks: readonly TaggedItem[], project = ""): string[] {
  const stats = tagStats(tasks, project);
  const mostUsed = [...stats].sort(([leftName, left], [rightName, right]) =>
    right.count - left.count || right.newest - left.newest || byName(leftName, rightName),
  ).slice(0, 6).map(([name]) => name);
  const used = new Set(mostUsed);
  const newest = [...stats].filter(([name]) => !used.has(name)).sort(([leftName, left], [rightName, right]) =>
    right.newest - left.newest || byName(leftName, rightName),
  ).slice(0, 4).map(([name]) => name);
  return [...mostUsed, ...newest].sort(byName);
}
