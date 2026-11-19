import { describe, expect, it } from "vitest";
import { attentionTotal, formatAge, limitedReasonText, reviewReasonText, statusRows } from "@/lib/dashboard";
import type { DashboardData } from "@/lib/api";

describe("statusRows", () => {
  it("lists the six counted statuses in order, missing ones as 0, and scales the bars to the largest count", () => {
    const rows = statusRows({ todo: 2, in_progress: 4, done: 1, cancelled: 9 });
    expect(rows.map((r) => r.key)).toEqual(["backlog", "todo", "blocked", "in_progress", "in_review", "done"]);
    expect(rows.map((r) => r.count)).toEqual([0, 2, 0, 4, 0, 1]);
    expect(rows.map((r) => r.width)).toEqual([0, 50, 0, 100, 0, 25]);
    expect(rows.find((r) => r.key === "in_progress")?.label).toBe("In progress");
  });

  it("draws empty bars when there is no work at all", () => {
    expect(statusRows({}).every((r) => r.width === 0 && r.count === 0)).toBe(true);
  });
});

describe("formatAge", () => {
  it("says an age in words and nothing when it is not known", () => {
    expect(formatAge(null)).toBeNull();
    expect(formatAge(Number.NaN)).toBeNull();
    expect(formatAge(5)).toBe("under a minute");
    expect(formatAge(60)).toBe("1 minute");
    expect(formatAge(12 * 60)).toBe("12 minutes");
    expect(formatAge(3600)).toBe("1 hour");
    expect(formatAge(5 * 3600)).toBe("5 hours");
    expect(formatAge(86_400)).toBe("1 day");
    expect(formatAge(3 * 86_400 + 100)).toBe("3 days");
  });
});

describe("reasons", () => {
  it("writes the review and limit reasons as sentences, and keeps an unknown reason as it is", () => {
    expect(reviewReasonText("no_reviewer_connected")).toBe("no reviewer connected");
    expect(reviewReasonText(null)).toBe("waiting for a reviewer");
    expect(reviewReasonText("something_new")).toBe("something_new");
    expect(limitedReasonText("pinned_limited")).toContain("pinned agent");
    expect(limitedReasonText("paused")).toContain("paused");
  });

  it("counts everything that needs attention", () => {
    const empty: DashboardData["attention"] = { reviews_waiting: [], blocked: [], stalled: [], limited: [] };
    expect(attentionTotal(empty)).toBe(0);
    expect(
      attentionTotal({
        ...empty,
        blocked: [{ id: "T-1", title: "a", blocked_by: ["T-2"] }],
        limited: [{ id: "T-3", title: "b", reason: "paused", agent: null, until: null }],
      }),
    ).toBe(2);
  });
});
