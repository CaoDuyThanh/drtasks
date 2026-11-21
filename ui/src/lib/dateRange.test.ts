import { describe, expect, it } from "vitest";
import { resolveDateRange } from "@/lib/dateRange";

const localDate = (date: Date) => [date.getFullYear(), String(date.getMonth() + 1).padStart(2, "0"), String(date.getDate()).padStart(2, "0")].join("-");

describe("resolveDateRange", () => {
  const now = new Date(2026, 0, 1, 0, 30);

  it("uses the local calendar day for Today", () => {
    expect(resolveDateRange("today", now).fromDate).toBe(localDate(now));
    expect(resolveDateRange("today", now).toDate).toBe(localDate(now));
  });

  it("starts the week on Monday, including across a year boundary", () => {
    expect(resolveDateRange("week", now)).toMatchObject({ fromDate: "2025-12-29", toDate: "2026-01-04" });
  });

  it("uses calendar month and year boundaries", () => {
    expect(resolveDateRange("month", now)).toMatchObject({ fromDate: "2026-01-01", toDate: "2026-01-31" });
    expect(resolveDateRange("year", now)).toMatchObject({ fromDate: "2026-01-01", toDate: "2026-12-31" });
  });

  it("accepts a custom range and rejects from after to", () => {
    expect(resolveDateRange("custom", now, "2025-12-31", "2026-01-02").valid).toBe(true);
    expect(resolveDateRange("custom", now, "2026-01-02", "2026-01-01").valid).toBe(false);
  });

  it("converts local day bounds to UTC instants across the spring DST boundary date", () => {
    const range = resolveDateRange("custom", new Date(2026, 2, 8, 12), "2026-03-08", "2026-03-08");
    expect(range.from).toBe(new Date(2026, 2, 8).toISOString());
    expect(range.toExclusive).toBe(new Date(2026, 2, 9).toISOString());
  });

  it("leaves All time unbounded", () => {
    expect(resolveDateRange("all", now)).toMatchObject({ valid: true, from: null, toExclusive: null });
  });
});
