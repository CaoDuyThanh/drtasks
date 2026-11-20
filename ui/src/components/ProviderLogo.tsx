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
      <img src={`/provider-logos/${info.logo}.svg`} alt="" aria-hidden="true" width={14} height={14} className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
      <span>{info.label}</span>
    </span>
  );
}
