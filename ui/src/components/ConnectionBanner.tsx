import { WifiOff } from "lucide-react";
import { useConnectionInfo } from "@/lib/live";

/** Shown while the change stream is down and being retried; gone as soon as it is back. */
export function ConnectionBanner() {
  const { state, attempt } = useConnectionInfo();
  if (state !== "reconnecting") return null;
  return (
    <div
      role="status"
      data-testid="connection-banner"
      className="border-b border-status-blocked/30 bg-status-blocked/10 px-4 py-2 text-sm text-status-blocked"
    >
      <div className="container flex flex-wrap items-center gap-x-3 gap-y-1 px-0">
        <WifiOff aria-hidden="true" className="h-4 w-4 shrink-0" />
        <span className="font-medium">{`Disconnected from the server, retrying… (attempt ${attempt})`}</span>
        <span>What you see may be out of date until the connection is back.</span>
      </div>
    </div>
  );
}
