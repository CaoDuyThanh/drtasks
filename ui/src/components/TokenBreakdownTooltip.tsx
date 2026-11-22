import { useEffect, useId, useLayoutEffect, useRef, useState, type PointerEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { ProviderLogo } from "@/components/ProviderLogo";
import type { ProviderTokenTotal } from "@/lib/providerTokens";
import { formatTokens } from "@/lib/format";

const TOOLTIP_WIDTH = 256;

function displayTotal(total: number | null, partial: boolean): string {
  if (total === null) return "n/a";
  return `${partial ? "≥ " : ""}${formatTokens(total)}`;
}

function spokenBreakdown(breakdown: ProviderTokenTotal[]): string {
  if (breakdown.length === 0) return "No provider details available.";
  return breakdown
    .map((provider) => {
      const providerTotal = `${provider.provider ?? "provider unknown"} ${displayTotal(provider.total, provider.partial)}`;
      const accounts = provider.accounts?.map((account) => `${account.label} ${displayTotal(account.total, account.partial)}`) ?? [];
      return [providerTotal, ...accounts].join(", ");
    })
    .join(". ");
}

/** A small, accessible provider breakdown that stays clear of scrollable table containers. */
export function TokenBreakdownTooltip({
  breakdown,
  accessibleName,
  children,
}: {
  breakdown: ProviderTokenTotal[];
  accessibleName: string;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState({ left: 8, top: 8 });
  const triggerRef = useRef<HTMLButtonElement>(null);
  const tooltipRef = useRef<HTMLDivElement>(null);
  const touchPointer = useRef(false);
  const reactId = useId();
  const tooltipId = `token-breakdown-${reactId}`;
  const descriptionId = `token-breakdown-description-${reactId}`;
  const description = spokenBreakdown(breakdown);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const trigger = triggerRef.current;
      const tooltip = tooltipRef.current;
      if (!trigger || !tooltip) return;
      const rect = trigger.getBoundingClientRect();
      const box = tooltip.getBoundingClientRect();
      const width = box.width || TOOLTIP_WIDTH;
      const height = box.height || 80;
      const visibleWidth = document.documentElement.clientWidth || window.innerWidth;
      const left = Math.max(8, Math.min(rect.left, visibleWidth - width - 8));
      const below = rect.bottom + height <= window.innerHeight;
      const top = below ? rect.bottom : Math.max(8, rect.top - height);
      setPosition({ left, top });
    };
    place();
    window.addEventListener("resize", place);
    document.addEventListener("scroll", place, true);
    return () => {
      window.removeEventListener("resize", place);
      document.removeEventListener("scroll", place, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        setOpen(false);
      }
    };
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, [open]);

  const onPointerDown = (event: PointerEvent<HTMLButtonElement>) => {
    touchPointer.current = event.pointerType === "touch";
  };

  return (
    <>
      <span id={descriptionId} className="sr-only">{`Provider totals: ${description}`}</span>
      <button
        ref={triggerRef}
        type="button"
        aria-label={accessibleName}
        aria-describedby={open ? tooltipId : descriptionId}
        className="cursor-help rounded-sm border-0 bg-transparent p-0 text-inherit focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        onPointerDown={onPointerDown}
        onPointerEnter={(event) => {
          touchPointer.current = event.pointerType === "touch";
          if (event.pointerType !== "touch") setOpen(true);
        }}
        onPointerLeave={(event) => {
          const next = event.relatedTarget;
          if (event.pointerType !== "touch" && !(next instanceof Node && tooltipRef.current?.contains(next))) setOpen(false);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onClick={() => {
          if (touchPointer.current) setOpen(true);
        }}
      >
        {children}
      </button>
      {open && createPortal(
        <div
          ref={tooltipRef}
          id={tooltipId}
          role="tooltip"
          data-testid="token-breakdown-tooltip"
          className="fixed z-[100] w-64 max-w-[calc(100vw-1rem)] rounded-md border bg-card p-2 text-card-foreground shadow-md"
          style={{ left: position.left, top: position.top }}
          onPointerEnter={() => setOpen(true)}
          onPointerLeave={(event) => {
            const next = event.relatedTarget;
            if (!(next instanceof Node && triggerRef.current?.contains(next))) setOpen(false);
          }}
        >
          <p className="mb-1 text-xs font-semibold">Tokens by provider</p>
          {breakdown.length === 0 ? (
            <p className="text-xs text-muted-foreground">No provider details available.</p>
          ) : (
            <ul className="space-y-1.5">
              {breakdown.map((provider) => (
                <li key={provider.provider ?? "unknown"}>
                  <div className="flex items-center justify-between gap-3 text-sm">
                    <ProviderLogo provider={provider.provider} />
                    <span className="shrink-0 tabular-nums">{displayTotal(provider.total, provider.partial)}</span>
                  </div>
                  {provider.accounts && (
                    <ul aria-label={`${provider.provider ?? "Unknown provider"} accounts`} className="ml-5 mt-0.5 space-y-0.5 text-xs text-muted-foreground">
                      {provider.accounts.map((account) => (
                        <li key={account.label} className="flex justify-between gap-3">
                          <span className="truncate">{account.label}</span>
                          <span className="shrink-0 tabular-nums">{displayTotal(account.total, account.partial)}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>,
        document.body,
      )}
    </>
  );
}
