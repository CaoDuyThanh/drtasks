import { X } from "lucide-react";
import { useCallback, useEffect, useRef, type KeyboardEvent } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { TaskDetail } from "@/components/TaskDetail";
import { Button } from "@/components/ui/button";

const TASK_ID = /^T-\d+$/;
const FOCUSABLE = "a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex='-1'])";

/**
 * The detail of the task named by `?task=T-5`, as a drawer on the right side of whatever page is
 * open. A modal dialog: focus moves into it, Tab stays inside, Escape or a click outside closes it
 * and the focus goes back to what opened it. Nothing else in the URL is touched.
 */
export function TaskDrawer() {
  const [params, setParams] = useSearchParams();
  const raw = params.get("task");
  const id = raw && TASK_ID.test(raw) ? raw : null;
  const open = id !== null;
  const dialog = useRef<HTMLDivElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);

  const close = useCallback(
    () =>
      setParams((prev) => {
        const next = new URLSearchParams(prev);
        next.delete("task");
        return next;
      }),
    [setParams],
  );

  // Focus in on open, back to the opener on close (not when only the task changes).
  useEffect(() => {
    if (!open) return;
    const opener = document.activeElement;
    closeButton.current?.focus();
    const overflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      document.body.style.overflow = overflow;
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [open, close]);

  if (!id) return null;

  const trapTab = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "Tab") return;
    const items = [...(dialog.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [])];
    if (items.length === 0) return e.preventDefault();
    const first = items[0];
    const last = items[items.length - 1];
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex justify-end">
      <div data-testid="drawer-backdrop" aria-hidden="true" className="absolute inset-0 bg-foreground/40" onClick={close} />
      <div
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-label={`Details of ${id}`}
        onKeyDown={trapTab}
        className="relative flex h-full w-full max-w-2xl flex-col border-l bg-background shadow-xl"
      >
        <div className="flex items-center justify-between gap-2 border-b px-4 py-2">
          <Link to={`/task/${id}`} className="rounded-sm text-sm underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            Open full page
          </Link>
          <Button ref={closeButton} variant="ghost" size="icon" aria-label="Close" onClick={close}>
            <X aria-hidden="true" className="h-4 w-4" />
          </Button>
        </div>
        <div className="flex-1 overflow-y-auto p-4">
          <TaskDetail id={id} headingLevel={2} />
        </div>
      </div>
    </div>
  );
}
