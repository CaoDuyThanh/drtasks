import type { Progress, Task } from "@/lib/api";

export const CONTAINER_KINDS = ["epic", "feature", "story"];

export function isContainer(t: Task): boolean {
  return CONTAINER_KINDS.includes(t.kind);
}

export interface TreeNode {
  item: Task;
  children: TreeNode[];
}

/** The number in a `T-<n>` id (creation order); anything else sorts last. */
export function idNumber(id: string): number {
  const m = /^T-(\d+)$/.exec(id);
  return m ? Number(m[1]) : Number.POSITIVE_INFINITY;
}

/**
 * Build the backlog tree from the flat list. Only items for which `visible` is true are shown.
 * An item is nested under its parent when that parent is shown; otherwise (no parent, an unknown
 * parent, or a parent the filter hides) it is a top-level row, so a matching item is never lost.
 * Siblings and top-level rows are in creation order (by the number of the id).
 */
export function buildTree(items: Task[], visible: (t: Task) => boolean = () => true): TreeNode[] {
  const shown = items
    .filter(visible)
    .sort((a, b) => idNumber(a.id) - idNumber(b.id) || a.id.localeCompare(b.id));
  const nodes = new Map<string, TreeNode>(shown.map((t) => [t.id, { item: t, children: [] }]));

  /** The shown parent of `t`, unless it is itself or part of a parent cycle. */
  const parentOf = (t: Task): TreeNode | undefined => {
    if (!t.parent || t.parent === t.id) return undefined;
    const parent = nodes.get(t.parent);
    if (!parent) return undefined;
    const seen = new Set([t.id]);
    for (let p: Task | undefined = parent.item; p; p = p.parent ? nodes.get(p.parent)?.item : undefined) {
      if (seen.has(p.id)) return undefined; // a cycle: show the item at the top level instead
      seen.add(p.id);
    }
    return parent;
  };

  const roots: TreeNode[] = [];
  for (const t of shown) {
    const node = nodes.get(t.id)!;
    const parent = parentOf(t);
    (parent ? parent.children : roots).push(node);
  }
  return roots;
}

/** Ids of every node that has children, at any depth. */
export function parentIds(nodes: TreeNode[]): string[] {
  return nodes.flatMap((n) => (n.children.length ? [n.item.id, ...parentIds(n.children)] : []));
}

/** How many rows the tree has when the nodes in `expanded` (by id) are open and the others are closed: what the table lists. */
export function visibleRowCount(nodes: TreeNode[], expanded: Record<string, boolean>): number {
  return nodes.reduce((sum, n) => sum + 1 + (expanded[n.item.id] ? visibleRowCount(n.children, expanded) : 0), 0);
}

export function countNodes(nodes: TreeNode[]): number {
  return nodes.reduce((sum, n) => sum + 1 + countNodes(n.children), 0);
}

/** Done points over total points as a whole percent; 0 when there are no points. */
export function percent(p: Progress): number {
  return p.total_points > 0 ? Math.round((p.done_points / p.total_points) * 100) : 0;
}
