import { Columns3 } from "lucide-react";
import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { Button } from "@/components/ui/button";
import { COLUMN_OPTIONS, LOCKED_COLUMNS, visibleCount } from "@/lib/columns";

/**
 * "Columns": a button that opens a small panel with one checkbox per column of the table. The panel
 * follows the button in the page, so Tab goes from the button into it; Escape and a click outside
 * close it. The Title cannot be hidden (the table always has one column), and says why.
 */
export function ColumnsMenu({ visible, onToggle, onReset }: { visible: ReadonlySet<string>; onToggle: (id: string) => void; onReset: () => void }) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panelId = useId();
  const headingId = useId();
  const reasonId = useId();

  // a press outside the button and the panel closes it
  useEffect(() => {
    if (!open) return;
    const onPress = (e: Event) => {
      if (root.current && !root.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", onPress);
    return () => document.removeEventListener("pointerdown", onPress);
  }, [open]);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape" && open) {
      e.stopPropagation(); // the drawer (Escape closes it too) stays where it is
      setOpen(false);
      button.current?.focus();
    }
  };

  return (
    <div ref={root} className="relative" onKeyDown={onKeyDown}>
      <Button ref={button} variant="outline" size="sm" aria-expanded={open} aria-controls={open ? panelId : undefined} onClick={() => setOpen((o) => !o)}>
        <Columns3 aria-hidden="true" className="mr-1.5 h-4 w-4" />
        Columns
      </Button>
      {open && (
        <div id={panelId} role="group" aria-labelledby={headingId} className="z-40 overflow-y-auto rounded-md border bg-card p-3 text-sm text-card-foreground shadow-md max-md:fixed max-md:inset-x-4 max-md:bottom-16 max-md:max-h-[60vh] max-md:w-auto md:absolute md:right-0 md:mt-1 md:max-h-[70vh] md:w-64">
          <p id={headingId} className="mb-2 font-medium tabular-nums">{`Columns ${visibleCount(visible)} of ${COLUMN_OPTIONS.length}`}</p>
          <ul className="space-y-1">
            {COLUMN_OPTIONS.map((c) => {
              const locked = LOCKED_COLUMNS.includes(c.id);
              return (
                <li key={c.id} className="flex items-center justify-between gap-2">
                  <label className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={visible.has(c.id)}
                      disabled={locked}
                      aria-describedby={locked ? reasonId : undefined}
                      onChange={() => onToggle(c.id)}
                      className="h-4 w-4 rounded border-input accent-[hsl(var(--primary))]"
                    />
                    {c.label}
                  </label>
                  {locked && (
                    <span id={reasonId} className="text-xs text-muted-foreground">
                      Always shown
                    </span>
                  )}
                </li>
              );
            })}
          </ul>
          <Button variant="outline" size="sm" className="mt-3 w-full" onClick={onReset}>
            Reset to default
          </Button>
        </div>
      )}
    </div>
  );
}
