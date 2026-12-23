import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Input } from "@/components/ui/input";
import type { Task } from "@/lib/api";
import { chooseTagShortlist, tagsForProject } from "@/lib/tagOptions";
import { MultiChoiceFilter } from "@/components/MultiChoiceFilter";
import { cn } from "@/lib/utils";

export function TagFilter({
  tasks,
  project,
  selected,
  onChange,
}: {
  tasks: Task[];
  project: string;
  selected: string[];
  onChange: (next: string[]) => void;
}) {
  const available = tagsForProject(tasks, project);
  const shortlist = chooseTagShortlist(tasks, project);
  const rowTags = [...new Set([...shortlist, ...selected])].sort((a, b) => a.localeCompare(b));
  const moreTags = available.filter((tag) => !rowTags.includes(tag));
  const trigger = useRef<HTMLButtonElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const focusPicked = useRef<string | null>(null);
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [popupPosition, setPopupPosition] = useState({ top: 0, left: 16 });

  useEffect(() => {
    if (open) searchInput.current?.focus();
  }, [open]);

  useEffect(() => {
    if (moreTags.length !== 0 || !open) return;
    setOpen(false);
    setSearch("");
    const picked = focusPicked.current;
    if (picked) {
      const button = [...(root.current?.querySelectorAll("button[aria-pressed]") ?? [])]
        .find((candidate) => candidate.textContent === picked);
      (button as HTMLButtonElement | undefined)?.focus();
      focusPicked.current = null;
    }
  }, [moreTags.length, open]);

  useLayoutEffect(() => {
    if (!open) return;
    const updatePosition = () => {
      const rect = trigger.current?.getBoundingClientRect();
      if (!rect) return;
      const width = Math.min(256, Math.max(0, window.innerWidth - 32));
      const left = Math.max(16, Math.min(rect.left, window.innerWidth - width - 16));
      const height = popup.current?.getBoundingClientRect().height || 288;
      const below = window.innerHeight - rect.bottom;
      const top = below < height && rect.top > height ? rect.top - height : rect.bottom;
      setPopupPosition({ top: Math.max(8, top), left });
    };
    updatePosition();
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open, moreTags.length]);

  useEffect(() => {
    if (!open) return;
    const closeOutside = (event: Event) => {
      if (!root.current?.contains(event.target as Node)) {
        setOpen(false);
        setSearch("");
      }
    };
    document.addEventListener("pointerdown", closeOutside);
    document.addEventListener("focusin", closeOutside);
    return () => {
      document.removeEventListener("pointerdown", closeOutside);
      document.removeEventListener("focusin", closeOutside);
    };
  }, [open]);

  if (rowTags.length === 0) return null;

  const close = (restoreFocus = true) => {
    setOpen(false);
    setSearch("");
    if (restoreFocus) trigger.current?.focus();
  };
  const visibleMore = moreTags.filter((tag) => tag.toLowerCase().includes(search.trim().toLowerCase()));

  return (
    <div
      ref={root}
      onKeyDown={(event) => {
        if (event.key === "Escape" && open) {
          event.preventDefault();
          close();
        } else if (event.key === "Tab" && open && !event.shiftKey) {
          const tabbables = popup.current?.querySelectorAll<HTMLElement>("input, button");
          if (tabbables?.item(tabbables.length - 1) === event.target) {
            window.setTimeout(() => {
              if (!root.current?.contains(document.activeElement)) close(false);
            }, 0);
          }
        }
      }}
    >
      <MultiChoiceFilter
        name="Tags"
        label="Tags (all must match)"
        options={rowTags.map((tag) => ({ value: tag, label: tag }))}
        selected={selected}
        onChange={onChange}
        trailing={moreTags.length > 0 ? (
          <div className="relative">
            <button
              ref={trigger}
              type="button"
              aria-expanded={open}
              aria-controls={open ? "more-tags-list" : undefined}
              onClick={() => {
                if (open) close(false);
                else setOpen(true);
              }}
              className="rounded px-0 py-1 text-xs font-medium text-muted-foreground underline-offset-2 hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              More tags ({moreTags.length})
            </button>
            {open && (
              <div
                ref={popup}
                id="more-tags-list"
                style={{ position: "fixed", top: popupPosition.top, left: popupPosition.left, width: "min(16rem, calc(100vw - 2rem))" }}
                className="z-50 rounded-md border border-input bg-card p-2 text-card-foreground shadow-md"
              >
                <Input ref={searchInput} aria-label="Search tags" value={search} onChange={(event) => setSearch(event.target.value)} className="mb-1 h-8" />
                <div role="listbox" aria-label="More tags" aria-multiselectable="true" className="max-h-52 overflow-auto">
                  {visibleMore.map((tag) => (
                    <button
                      key={tag}
                      type="button"
                      role="option"
                      aria-selected={false}
                      onClick={() => {
                        focusPicked.current = tag;
                        onChange([...selected, tag]);
                        if (moreTags.length > 1) searchInput.current?.focus();
                      }}
                      className={cn("flex min-h-8 w-full items-center rounded px-2 py-1 text-left text-sm hover:bg-accent hover:text-accent-foreground focus-visible:bg-accent focus-visible:outline-none")}
                    >
                      {tag}
                    </button>
                  ))}
                  {visibleMore.length === 0 && <p className="px-2 py-2 text-sm text-muted-foreground">No matching tags</p>}
                </div>
              </div>
            )}
          </div>
        ) : undefined}
      />
    </div>
  );
}
