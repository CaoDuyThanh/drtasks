import { providerInfo } from "@/lib/provider";
import { cn } from "@/lib/utils";

/**
 * The logo of a provider with its name as visible text, so the logo is never the only signal (T-104).
 * The logo itself is decorative: the name next to it is what a screen reader and a person read.
 */
export function ProviderLogo({ provider, className }: { provider: string | null | undefined; className?: string }) {
  const info = providerInfo(provider);
  return (
    <span data-testid="provider-logo" data-logo={info.logo} className={cn("inline-flex items-center gap-1 whitespace-nowrap text-xs font-medium", className)}>
      {info.logo === "unknown" ? (
        <svg aria-label="provider unknown" role="img" viewBox="0 0 16 16" width={14} height={14} className="h-3.5 w-3.5 shrink-0 text-muted-foreground" fill="none" stroke="currentColor" strokeWidth="1.5">
          <circle cx="8" cy="8" r="6.25" />
          <path strokeLinecap="round" strokeLinejoin="round" d="M6.4 6.1a1.7 1.7 0 1 1 2.9 1.2c-.8.7-1.3 1-1.3 2" />
          <circle cx="8" cy="11.6" r=".5" fill="currentColor" stroke="none" />
        </svg>
      ) : (
        <img src={`/provider-logos/${info.logo}.svg`} alt="" aria-hidden="true" width={14} height={14} className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
      )}
      <span>{info.label}</span>
    </span>
  );
}
