import { type ReactNode, useId } from "react";
import { Input, Select } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import type { Task } from "@/lib/api";
import { EMPTY_FILTERS, hasFilters, type Filters } from "@/lib/filters";
import { KINDS } from "@/lib/kinds";
import { STATUSES } from "@/lib/status";
import { cn } from "@/lib/utils";
import { MultiChoiceFilter } from "@/components/MultiChoiceFilter";
import { MultiSelectDropdown } from "@/components/MultiSelectDropdown";

interface Option {
  value: string;
  label: string;
}

const unique = (values: (string | null | undefined)[]): string[] =>
  [...new Set(values.filter((v): v is string => !!v))].sort((a, b) => a.localeCompare(b));

/** Append selected values missing from today's data so old or shared links remain visible and clearable. */
function withCurrent(options: Option[], current: string[]): Option[] {
  return [...options, ...current.filter((value) => !options.some((option) => option.value === value)).map((value) => ({ value, label: value }))];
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

  const selects: { key: "status" | "kind" | "role" | "agent"; label: string; options: Option[] }[] = [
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
          <MultiSelectDropdown
            key={key}
            label={label}
            options={withCurrent(options, filters[key])}
            selected={filters[key]}
            onChange={(next) => set(key, next)}
          />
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
        <MultiChoiceFilter
          name="Tags"
          label="Tags (all must match)"
          options={tags.map((tag) => ({ value: tag, label: tag }))}
          selected={filters.tags}
          onChange={(next) => set("tags", next)}
        />
      )}
    </form>
  );
}
