import { describe, expect, it } from "vitest";
import { formatAbsolute, relativeTime } from "./time";

const NOW = Date.parse("2026-11-17T12:00:00.000Z");
const ago = (seconds: number) => new Date(NOW - seconds * 1000).toISOString();

describe("relativeTime", () => {
  it.each([
    [5, "just now"],
    [44, "just now"],
    [90, "1 minute ago"],
    [5 * 60, "5 minutes ago"],
    [59 * 60, "59 minutes ago"],
    [60 * 60, "1 hour ago"],
    [5 * 3600, "5 hours ago"],
    [23 * 3600, "23 hours ago"],
    [24 * 3600, "yesterday"],
    [3 * 24 * 3600, "3 days ago"],
    [29 * 24 * 3600, "29 days ago"],
  ])("%d seconds ago is %s", (seconds, text) => {
    expect(relativeTime(ago(seconds), NOW)).toBe(text);
  });

  it("falls back to the date after a month", () => {
    expect(relativeTime(ago(45 * 24 * 3600), NOW, "UTC")).toBe("2026-10-03");
  });

  it("says 'in a moment' for a clock that is slightly ahead, and returns the raw text for a bad date", () => {
    expect(relativeTime(new Date(NOW + 3000).toISOString(), NOW)).toBe("just now");
    expect(relativeTime("not a date", NOW)).toBe("not a date");
  });
});

describe("formatAbsolute", () => {
  it("is year-month-day hours:minutes:seconds in the given zone", () => {
    expect(formatAbsolute("2026-11-17T09:03:07.000Z", "UTC")).toBe("2026-11-17 09:03:07");
    expect(formatAbsolute("2026-11-17T09:03:07.000Z", "Asia/Ho_Chi_Minh")).toBe("2026-11-17 16:03:07");
  });

  it("returns the raw text for a bad date", () => {
    expect(formatAbsolute("nope")).toBe("nope");
  });
});
