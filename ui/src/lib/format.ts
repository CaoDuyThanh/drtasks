/** 3 -> "3", 2.5 -> "2.5", 0.1 + 0.2 -> "0.3". */
export function points(n: number): string {
  return String(Math.round(n * 100) / 100);
}

/** "1 pt", "2.5 pts", "0 pts". */
export function pts(n: number): string {
  return `${points(n)} ${n === 1 ? "pt" : "pts"}`;
}

/** `512 B`, `1.5 KiB`, `10.0 MiB`, `1.0 GiB`: a size in bytes for people. */
export function formatBytes(n: number): string {
  if (n < 1024) return `${Math.max(0, Math.trunc(n))} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MiB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(1)} GiB`;
}

/**
 * A token count for people, the same rule as the CLI (`human_tokens`) and the same table of cases
 * (`tokenCases.json`): under 1,000 the exact number; then ONE decimal and the unit K (thousand), M
 * (million) or B (billion). Whole-number arithmetic, half up, so a count that rounds up to 1000 of a
 * unit moves to the next one: 999,960 is `1.0M`, not `1000.0K`.
 */
export function formatTokens(n: number): string {
  const v = Math.max(0, Math.trunc(n));
  if (v < 1000) return String(v);
  const units: [number, string][] = [
    [1e3, "K"],
    [1e6, "M"],
    [1e9, "B"],
  ];
  for (const [unit, name] of units) {
    const tenths = Math.floor((v * 10 + unit / 2) / unit); // the count in tenths of this unit
    if (tenths < 10_000 || name === "B") return `${Math.floor(tenths / 10)}.${tenths % 10}${name}`;
  }
  return String(v);
}

/** The exact number, with separators: the title of a short count. */
export function exactTokens(n: number): string {
  return Math.max(0, Math.trunc(n)).toLocaleString("en-US");
}
