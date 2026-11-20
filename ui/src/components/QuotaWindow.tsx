import type { AccountWindow } from "@/lib/api";
import { barWidth, hasBar, windowName, windowText } from "@/lib/accounts";
import { cn } from "@/lib/utils";

/**
 * One window of an account: its name, the full text (percent, reset time, age, state) and a bar. The bar
 * is hidden from screen readers and is drawn only for a real reading; unknown and reset windows have no bar.
 */
export function QuotaWindow({ window, warn = false }: { window: AccountWindow; warn?: boolean }) {
  const text = windowText(window);
  return (
    <div className="min-w-0 space-y-1" data-testid={`window-${window.window}`}>
      <p className="text-sm">
        <span className="font-medium">{windowName(window.window)}</span>: <span className={cn(warn && "font-medium text-status-blocked")}>{text}</span>
      </p>
      {hasBar(window) && (
        <div aria-hidden="true" className="h-2 overflow-hidden rounded-full bg-secondary">
          <div className={cn("h-full rounded-full", warn ? "bg-status-blocked" : "bg-status-active")} style={{ width: `${barWidth(window)}%` }} />
        </div>
      )}
    </div>
  );
}
