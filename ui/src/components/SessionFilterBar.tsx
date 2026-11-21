import { type ReactNode, useId } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { MultiSelectDropdown, type MultiSelectOption } from "@/components/MultiSelectDropdown";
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
  const roles = unique(sessions.map((session) => session.role)).map((value): MultiSelectOption => ({ value, label: value }));
  const states: MultiSelectOption[] = ["listening", "busy", "idle", "stalled", "limited"].map((value) => ({ value, label: value }));
  const providers: MultiSelectOption[] = [{ value: "claude", label: "Claude" }, { value: "codex", label: "Codex" }];
  const accounts = unique(sessions.map((session) => session.account?.label)).map((value): MultiSelectOption => ({ value, label: value }));

  return (
    <form role="search" aria-label="Filter sessions" className="space-y-3" onSubmit={(event) => event.preventDefault()}>
      <div className="flex flex-wrap items-end gap-3">
        <Field label="Search" className="min-w-[14rem] flex-[2]">
          {(id) => <Input id={id} type="search" value={filters.q} placeholder="Search names and models" autoComplete="off" onChange={(event) => set("q", event.target.value, true)} />}
        </Field>
        {roles.length > 0 && <MultiSelectDropdown label="Role" options={roles} selected={filters.role} onChange={(next) => set("role", next)} />}
        <MultiSelectDropdown label="State" options={states} selected={filters.state} onChange={(next) => set("state", next)} />
        <MultiSelectDropdown label="Provider" options={providers} selected={filters.provider} onChange={(next) => set("provider", next as SessionFilters["provider"])} />
        {accounts.length > 0 && <MultiSelectDropdown label="Account" options={accounts} selected={filters.account} onChange={(next) => set("account", next)} />}
        {hasSessionFilters(filters) && <Button type="button" variant="ghost" size="sm" onClick={onClear}>Clear filters</Button>}
      </div>
    </form>
  );
}
