import { useLayoutEffect, useState } from "react";

/**
 * The width of an element in pixels, kept up to date (when the window or the layout changes).
 * Give it the element itself (from a callback ref kept in state), so it also works for an element
 * that appears later. `fallback` is used until there is a width, and where there is no layout at all (tests).
 */
export function useElementWidth(el: HTMLElement | null, fallback = 900): number {
  const [width, setWidth] = useState(fallback);
  useLayoutEffect(() => {
    if (!el) return;
    const measure = () => setWidth(el.clientWidth || fallback);
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(el);
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [el, fallback]);
  return width;
}
