import type { AnchorHTMLAttributes } from "react";
import { Link, useMatch, useSearchParams } from "react-router-dom";

/**
 * A link to a task. It points at the full page (`/task/T-5`, so it also works in a new tab or when
 * copied), but a plain click on a list page opens the detail drawer on top of the page instead
 * (`?task=T-5`, which keeps everything else in the URL). On the detail page itself, and for a click
 * with a modifier key or a middle click, it is an ordinary link.
 */
export function TaskLink({ id, ...rest }: { id: string } & Omit<AnchorHTMLAttributes<HTMLAnchorElement>, "href">) {
  const onDetailPage = useMatch("/task/:id") !== null;
  const [, setParams] = useSearchParams();
  return (
    <Link
      to={`/task/${id}`}
      {...rest}
      onClick={(e) => {
        rest.onClick?.(e);
        if (onDetailPage || e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
        e.preventDefault();
        setParams((prev) => {
          const next = new URLSearchParams(prev);
          next.set("task", id);
          return next;
        });
      }}
    />
  );
}
