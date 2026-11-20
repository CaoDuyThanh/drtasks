import { ProviderLogo } from "@/components/ProviderLogo";
import type { Account } from "@/lib/api";
import { accountBadge, overWarn, sessionCountText } from "@/lib/accounts";
import { QuotaWindow } from "@/components/QuotaWindow";

/**
 * The Accounts strip above the session cards: one card per provider account with its 5 h and weekly windows,
 * how many sessions use it, and how many sessions have no account (their quota is unknown). Nothing at all
 * when there are neither accounts nor such sessions (no empty box).
 */
export function AccountsStrip({ accounts, unaccounted }: { accounts: Account[]; unaccounted: number }) {
  if (accounts.length === 0 && unaccounted === 0) return null;
  return (
    <section aria-labelledby="accounts-heading" className="space-y-3">
      <h2 id="accounts-heading" className="text-base font-semibold tracking-tight">
        Accounts
      </h2>
      {unaccounted > 0 && (
        <p className="text-sm text-muted-foreground" data-testid="unaccounted-sessions">
          {unaccounted === 1 ? "1 session has no account (quota unknown)" : `${unaccounted} sessions have no account (quota unknown)`}
        </p>
      )}
      {accounts.length > 0 && (
        <ul aria-label="Accounts" className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {accounts.map((a) => {
            const warned = new Set(overWarn(a).map((w) => w.window));
            return (
              <li key={a.label} data-testid={`account-${a.label}`} className="space-y-3 rounded-lg border bg-card p-4 text-card-foreground">
                <div className="flex items-start justify-between gap-2">
                  <span className="flex min-w-0 flex-wrap items-center gap-2">
                    <span className="min-w-0 break-words font-medium">{accountBadge(a)}</span>
                    <ProviderLogo provider={a.provider} />
                  </span>
                  <span className="shrink-0 text-xs text-muted-foreground">{sessionCountText(a.sessions)}</span>
                </div>
                {a.windows.map((w) => (
                  <QuotaWindow key={w.window} window={w} warn={warned.has(w.window)} />
                ))}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
