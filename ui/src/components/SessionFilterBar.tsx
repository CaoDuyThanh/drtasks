import { type ReactNode, useId } from "react";
import { Button } from "@/components/ui/button";
import { Input, Select } from "@/components/ui/input";
import type { Session } from "@/lib/api";
import { hasSessionFilters, type SessionFilters } from "@/lib/sessionFilters";
import { cn } from "@/lib/utils";

function Field({ label, children, className }: { label: string; children: (id: string) => ReactNode; className?: string }) {
  const id = useId();
  return (
    <div className={cn("flex min-w-[9rem] flex-1 flex-col gap-1", className)}>
      <label htmlFor={id} className="text-xs font-medium text-muted-foreground">{label}</label>
      {children(id)}
    </div>
  );
}

const unique = (values: (string | null | undefined)[]) => [...new Set(values.filter((value): value is string => !!value))].sort((a, b) => a.localeCompare(b));

export function SessionFilterBar({
  sessions,
  filters,
  onChange,
  onClear,
}: {
  sessions: Session[];
  filters: SessionFilters;
  onChange: (next: SessionFilters, replace?: boolean) => void;
  onClear: () => void;
}) {
  const set = <K extends keyof SessionFilters>(key: K, value: SessionFilters[K], replace = false) => onChange({ ...filters, [key]: value }, replace);
  const options = {
    projects: unique([...sessions.map((session) => session.project), filters.project]),
    roles: unique(sessions.map((session) => session.role)),
    accounts: unique(sessions.map((session) => session.account?.label)),
  };

  return (
    <form role="search" aria-label="Filter sessions" className="space-y-3" onSubmit={(event) => event.preventDefault()}>
      <div className="flex flex-wrap items-end gap-3">
        <Field label="Search" className="min-w-[14rem] flex-[2]">
          {(id) => <Input id={id} type="search" value={filters.q} placeholder="Search names and models" autoComplete="off" onChange={(event) => set("q", event.target.value, true)} />}
        </Field>
        <Field label="Project">
          {(id) => <Select id={id} value={filters.project} onChange={(event) => set("project", event.target.value)}><option value="">All</option>{options.projects.map((value) => <option key={value} value={value}>{value}</option>)}</Select>}
        </Field>
        <Field label="Role">
          {(id) => <Select id={id} value={filters.role} onChange={(event) => set("role", event.target.value)}><option value="">All</option>{options.roles.map((value) => <option key={value} value={value}>{value}</option>)}</Select>}
        </Field>
        <Field label="State">
          {(id) => <Select id={id} value={filters.state} onChange={(event) => set("state", event.target.value)}><option value="">All</option>{["listening", "busy", "idle", "stalled", "limited"].map((value) => <option key={value} value={value}>{value}</option>)}</Select>}
        </Field>
        <Field label="Provider">
          {(id) => <Select id={id} value={filters.provider} onChange={(event) => set("provider", event.target.value as SessionFilters["provider"])}><option value="">All</option><option value="claude">Claude</option><option value="codex">Codex</option></Select>}
        </Field>
        <Field label="Account">
          {(id) => <Select id={id} value={filters.account} onChange={(event) => set("account", event.target.value)}><option value="">All</option>{options.accounts.map((value) => <option key={value} value={value}>{value}</option>)}</Select>}
        </Field>
        {hasSessionFilters(filters) && <Button type="button" variant="ghost" size="sm" onClick={onClear}>Clear filters</Button>}
      </div>
    </form>
  );
}
