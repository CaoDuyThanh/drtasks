import { cn } from "@/lib/utils";
import type { ReactNode } from "react";

export interface MultiChoiceOption {
  value: string;
  label: string;
}

/** Shared pill buttons for filters that accept any of several selected values. */
export function MultiChoiceFilter({
  name,
  label = name,
  options,
  selected,
  onChange,
  trailing,
}: {
  name: string;
  label?: string;
  options: readonly MultiChoiceOption[];
  selected: readonly string[];
  onChange: (next: string[]) => void;
  trailing?: ReactNode;
}) {
  return (
    <div role="group" aria-label={name} className="flex min-w-0 flex-wrap items-center gap-2">
      <span className="text-xs font-medium text-muted-foreground" aria-hidden="true">{label}</span>
      {options.map(({ value, label: optionLabel }) => {
        const on = selected.includes(value);
        return (
          <button
            key={value}
            type="button"
            aria-pressed={on}
            onClick={() => onChange(on ? selected.filter((current) => current !== value) : [...selected, value])}
            className={cn(
              "rounded-full border px-2.5 py-0.5 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
              on ? "border-transparent bg-primary text-primary-foreground" : "bg-background hover:bg-accent",
            )}
          >
            {optionLabel}
          </button>
        );
      })}
      {trailing}
    </div>
  );
}
