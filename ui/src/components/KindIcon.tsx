import { kindInfo } from "@/lib/kinds";

/** An icon for the kind, with the kind as text for screen readers. */
export function KindIcon({ kind }: { kind: string }) {
  const { label, icon: Icon } = kindInfo(kind);
  return (
    <span className="inline-flex items-center text-muted-foreground" title={label}>
      <Icon aria-hidden="true" className="h-4 w-4" />
      <span className="sr-only">{label}</span>
    </span>
  );
}
