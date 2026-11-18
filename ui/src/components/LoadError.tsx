import { Button } from "@/components/ui/button";

/** The "cannot load" notice of the data views, with a Retry button. */
export function LoadError({ hasData, onRetry }: { hasData: boolean; onRetry: () => void }) {
  return (
    <div role="alert" className="flex flex-wrap items-center gap-3 rounded-lg border border-destructive p-4 text-destructive">
      <span>{hasData ? "Cannot refresh the data; this is the last data received." : "Cannot load the data."}</span>
      <Button variant="outline" size="sm" onClick={onRetry}>
        Retry
      </Button>
    </div>
  );
}
