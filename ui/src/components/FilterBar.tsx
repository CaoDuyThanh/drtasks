import { type ReactNode, useId } from "react";
import { Input, Select } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import type { Task } from "@/lib/api";
import { EMPTY_FILTERS, hasFilters, type Filters } from "@/lib/filters";
import { KINDS } from "@/lib/kinds";
import { STATUSES } from "@/lib/status";
import { cn } from "@/lib/utils";

interface Option {
  value: string;
  label: string;
}

const unique = (values: (string | null | undefined)[]): string[] =>
  [...new Set(values.filter((v): v is string => !!v))].sort((a, b) => a.localeCompare(b));

/** Options for a select: "All", then the known ones, then values found in the data, and always the selected one. */
function withCurrent(options: Option[], current: string): Option[] {
  return current && !options.some((o) => o.value === current) ? [...options, { value: current, label: current }] : options;
}

function Field({ label, children, className }: { label: string; children: (id: string) => ReactNode; className?: string }) {
  const id = useId();
  return (
    <div className={cn("flex min-w-[9rem] flex-1 flex-col gap-1", className)}>
      <label htmlFor={id} className="text-xs font-medium text-muted-foreground">
        {label}
      </label>
      {children(id)}
    </div>
  );
}

export function FilterBar({
  tasks,
  filters,
  onChange,
  onClear,
  showCancelledSwitch = false,
}: {
  tasks: Task[];
  filters: Filters;
  /** What "Clear filters" does when it should do more than empty the filters (the backlog also clears its sort). */
  onClear?: () => void;
  /** The view hides cancelled items unless this is on (the board and the Gantt chart; the backlog shows them always). */
  showCancelledSwitch?: boolean;
  /** `replace`: do not add a history entry (typing in the search box). */
  onChange: (next: Filters, replace?: boolean) => void;
}) {
  const set = <K extends keyof Filters>(key: K, value: Filters[K], replace = false) => onChange({ ...filters, [key]: value }, replace);

  const selects: { key: "project" | "status" | "kind" | "role" | "agent"; label: string; options: Option[] }[] = [
    { key: "project", label: "Project", options: unique(tasks.map((t) => t.project)).map((v) => ({ value: v, label: v })) },
    {
      key: "status",
      label: "Status",
      options: [
        ...STATUSES.map((s) => ({ value: s.key, label: s.label })),
        ...unique(tasks.map((t) => t.status))
          .filter((s) => !STATUSES.some((k) => k.key === s))
          .map((v) => ({ value: v, label: v })),
      ],
    },
    { key: "kind", label: "Kind", options: KINDS.map((k) => ({ value: k.key, label: k.label })) },
    { key: "role", label: "Role", options: unique(tasks.map((t) => t.assignee_role)).map((v) => ({ value: v, label: v })) },
    { key: "agent", label: "Agent", options: unique(tasks.map((t) => t.agent)).map((v) => ({ value: v, label: v })) },
  ];
  const tags = unique([...tasks.flatMap((t) => t.tags), ...filters.tags]);

  return (
    <form role="search" aria-label="Filter the backlog" className="space-y-3" onSubmit={(e) => e.preventDefault()}>
      <div className="flex flex-wrap items-end gap-3">
        <Field label="Search" className="min-w-[14rem] flex-[2]">
          {(id) => (
            <Input
              id={id}
              type="search"
              value={filters.q}
              placeholder="Search titles, text, notes"
              autoComplete="off"
              onChange={(e) => set("q", e.target.value, true)}
            />
          )}
        </Field>
        {selects.map(({ key, label, options }) => (
          <Field key={key} label={label}>
            {(id) => (
              <Select id={id} value={filters[key]} onChange={(e) => set(key, e.target.value)}>
                <option value="">All</option>
                {withCurrent(options, filters[key]).map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
              </Select>
            )}
          </Field>
        ))}
        <Field label="Issue" className="flex-none basis-44">
          {(id) => (
            <Select id={id} value={filters.issue} onChange={(e) => set("issue", e.target.value as Filters["issue"])}>
              <option value="">All</option>
              <option value="has">Has an issue</option>
              <option value="none">Has none</option>
            </Select>
          )}
        </Field>
        {showCancelledSwitch && (
          <label className="flex h-9 items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={filters.cancelled}
              onChange={(e) => set("cancelled", e.target.checked)}
              className="h-4 w-4 rounded border-input accent-[hsl(var(--primary))]"
            />
            Show cancelled
          </label>
        )}
        {hasFilters(filters) && (
          <Button variant="ghost" size="sm" onClick={() => (onClear ? onClear() : onChange(EMPTY_FILTERS))}>
            Clear filters
          </Button>
        )}
      </div>

      {tags.length > 0 && (
        <div role="group" aria-label="Tags" className="flex flex-wrap items-center gap-2">
          <span className="text-xs font-medium text-muted-foreground" aria-hidden="true">
            Tags (all must match)
          </span>
          {tags.map((tag) => {
            const on = filters.tags.includes(tag);
            return (
              <button
                key={tag}
                type="button"
                aria-pressed={on}
                onClick={() => set("tags", on ? filters.tags.filter((t) => t !== tag) : [...filters.tags, tag])}
                className={cn(
                  "rounded-full border px-2.5 py-0.5 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                  on ? "border-transparent bg-primary text-primary-foreground" : "bg-background hover:bg-accent",
                )}
              >
                {tag}
              </button>
            );
          })}
        </div>
      )}
    </form>
  );
}
