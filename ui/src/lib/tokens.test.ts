import { describe, expect, it } from "vitest";
import { averagePieces, chartTop, dayLabel, labelStep, rangeFrom, withoutCostNote, type DaySeries } from "@/lib/tokens";
import { tokenSum } from "@/test/fixtures";

function day(date: string, work: number, review: number, avg: number | null): DaySeries {
  return { date, work: tokenSum(work), review: tokenSum(review), completed: avg === null ? 0 : 1, avg_billable_per_completed: avg };
}

describe("the range in the address", () => {
  it("is one of the offered ranges, else 7 days", () => {
    expect(rangeFrom("30")).toBe(30);
    expect(rangeFrom("90")).toBe(90);
    expect(rangeFrom("12")).toBe(7);
    expect(rangeFrom(null)).toBe(7);
    expect(rangeFrom("abc")).toBe(7);
  });
});

describe("the graph's numbers", () => {
  it("the top of the axis is the largest stacked day or average, at least 1", () => {
    expect(chartTop([])).toBe(1);
    expect(chartTop([day("2026-11-10", 100, 50, 80), day("2026-11-11", 10, 10, 400)])).toBe(400);
    expect(chartTop([day("2026-11-10", 100, 50, null)])).toBe(150);
  });

  it("the average line breaks at a day without an average: it is never drawn as 0", () => {
    const series = [day("a", 1, 0, 10), day("b", 1, 0, 20), day("c", 1, 0, null), day("d", 1, 0, 30)];
    const pieces = averagePieces(series, (i) => i * 10, (v) => v);
    expect(pieces.map((p) => p.map((q) => q.day))).toEqual([[0, 1], [3]]);
    expect(pieces.flat().every((q) => q.y !== 0)).toBe(true);
  });

  it("the x labels thin out with the range", () => {
    expect(labelStep(7)).toBe(1);
    expect(labelStep(30)).toBe(5);
    expect(labelStep(90)).toBe(13);
  });
});

describe("words", () => {
  it("a day label is short and in UTC", () => {
    expect(dayLabel("2026-11-19")).toBe("Nov 19");
  });

  it("the note counts the items left out, and says nothing when there are none", () => {
    expect(withoutCostNote(0)).toBeNull();
    expect(withoutCostNote(1)).toBe("1 item without cost (not counted)");
    expect(withoutCostNote(3)).toBe("3 items without cost (not counted)");
  });
});
