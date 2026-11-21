import { useEffect, useId, useRef, useState } from "react";
import { Check } from "lucide-react";
import { Select } from "@/components/ui/input";
import { cn } from "@/lib/utils";

export interface MultiSelectOption {
  value: string;
  label: string;
}

/** A select-styled multi-choice control that keeps its list open while values are toggled. */
export function MultiSelectDropdown({
  id,
  label,
  options,
  selected,
  onChange,
}: {
  id?: string;
  label: string;
  options: readonly MultiSelectOption[];
  selected: readonly string[];
  onChange: (next: string[]) => void;
}) {
  const generatedId = useId();
  const controlId = id ?? generatedId;
  const labelId = `${controlId}-label`;
  const listId = `${controlId}-listbox`;
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLSelectElement>(null);
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);

  useEffect(() => {
    if (!open) return;
    const closeOutside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    };
    document.addEventListener("pointerdown", closeOutside);
    return () => document.removeEventListener("pointerdown", closeOutside);
  }, [open]);

  if (options.length === 0) return null;

  const toggle = (value: string) => {
    onChange(selected.includes(value) ? selected.filter((item) => item !== value) : [...selected, value]);
  };
  const moveActive = (step: number) => setActiveIndex((index) => (index + step + options.length) % options.length);
  const openList = (direction = 1) => {
    const selectedIndex = options.findIndex((option) => selected.includes(option.value));
    setActiveIndex(selectedIndex >= 0 ? selectedIndex : direction > 0 ? 0 : options.length - 1);
    setOpen(true);
  };
  const closeList = () => {
    setOpen(false);
    trigger.current?.focus();
  };
  const onKeyDown = (event: React.KeyboardEvent<HTMLSelectElement>) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!open) openList(event.key === "ArrowDown" ? 1 : -1);
      else moveActive(event.key === "ArrowDown" ? 1 : -1);
    } else if ((event.key === "Enter" || event.key === " ") && !open) {
      event.preventDefault();
      openList();
    } else if ((event.key === "Enter" || event.key === " ") && open) {
      event.preventDefault();
      toggle(options[activeIndex].value);
    } else if (event.key === "Escape" && open) {
      event.preventDefault();
      closeList();
    } else if (event.key === "Home" && open) {
      event.preventDefault();
      setActiveIndex(0);
    } else if (event.key === "End" && open) {
      event.preventDefault();
      setActiveIndex(options.length - 1);
    } else if (event.key === "Tab" && open) {
      setOpen(false);
    }
  };

  const selectedLabel = selected.length === 0
    ? "All"
    : selected.length === 1
      ? options.find((option) => option.value === selected[0])?.label ?? selected[0]
      : `${selected.length} selected`;

  return (
    <div ref={root} className="relative flex min-w-[9rem] flex-1 flex-col gap-1">
      <label id={labelId} htmlFor={controlId} className="text-xs font-medium text-muted-foreground">{label}</label>
      <Select
        ref={trigger}
        id={controlId}
        value={selectedLabel}
        aria-labelledby={labelId}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={open ? `${listId}-option-${activeIndex}` : undefined}
        onPointerDown={(event) => {
          event.preventDefault();
          trigger.current?.focus();
        }}
        onChange={(event) => event.preventDefault()}
        onClick={() => open ? closeList() : openList()}
        onKeyDown={onKeyDown}
        className="h-8 py-0"
      >
        <option value={selectedLabel}>{selectedLabel}</option>
      </Select>
      {open && (
        <div
          id={listId}
          role="listbox"
          aria-labelledby={labelId}
          aria-multiselectable="true"
          className="absolute left-0 top-full z-50 mt-1 max-h-60 w-full max-w-full overflow-auto rounded-md border border-input bg-card py-1 text-sm text-card-foreground shadow-md"
        >
          {options.map((option, index) => {
            const isSelected = selected.includes(option.value);
            return (
              <div
                key={option.value}
                id={`${listId}-option-${index}`}
                role="option"
                aria-selected={isSelected}
                onMouseEnter={() => setActiveIndex(index)}
                onClick={() => toggle(option.value)}
                className={cn(
                  "flex min-h-8 cursor-default items-center gap-2 px-2 py-1.5 outline-none",
                  index === activeIndex || isSelected ? "bg-accent text-accent-foreground" : "hover:bg-accent hover:text-accent-foreground",
                )}
              >
                <span aria-hidden="true" className="flex h-4 w-4 shrink-0 items-center justify-center">
                  {isSelected && <Check className="h-3.5 w-3.5" />}
                </span>
                <span className="min-w-0 truncate">{option.label}</span>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
