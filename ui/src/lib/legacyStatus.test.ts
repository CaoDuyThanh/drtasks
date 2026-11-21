// The server no longer returns these two statuses (a picked item is `in_progress` at once). An
// older server, an old bookmark or a copied URL can still carry them: the UI must show them as
// an unknown status, neutral and with their raw text, and never fail. This is the only place
// that names them.
import { describe, expect, it } from "vitest";
import { buildColumns, columnKeyOf, COLUMNS, visibleColumns } from "./board";
import { cardView } from "./card";
import { EMPTY_FILTERS, matchesFilters, parseFilters } from "./filters";
import { statusInfo, STATUSES, UNKNOWN_STATUS } from "./status";
import { task } from "@/test/fixtures";

const LEGACY = ["awaiting_confirmation", "awaiting_review_confirmation"];

describe("a legacy status that the server no longer returns", () => {
  it("is not a known status any more", () => {
    for (const key of LEGACY) {
      expect(STATUSES.map((s) => s.key)).not.toContain(key);
      expect(COLUMNS.flatMap((c) => c.statuses)).not.toContain(key);
    }
  });

  it("renders as a neutral status with its raw text", () => {
    for (const key of LEGACY) {
      const info = statusInfo(key);
      expect(info.label).toBe(key);
      expect(info.group).toBe(UNKNOWN_STATUS.group);
      expect(info.icon).toBe(UNKNOWN_STATUS.icon);
    }
  });

  it("lands in the Other column of the board, and its card says what the status was", () => {
    for (const key of LEGACY) {
      expect(columnKeyOf(key)).toBe("other");
      const item = task("T-1", { status: key });
      const other = buildColumns([item]).find((c) => c.def.key === "other")!;
      expect(other.cards).toEqual([item]);
      expect(visibleColumns(buildColumns([item]), false).map((c) => c.def.key)).toContain("other");
      expect(cardView(item).subLabel).toBe(key);
    }
  });

  it("can still be used as a filter in a URL, and then matches only items with exactly that status", () => {
    const f = parseFilters(new URLSearchParams("status=awaiting_confirmation"));
    expect(f.status).toEqual(["awaiting_confirmation"]);
    expect(matchesFilters(task("T-1", { status: "awaiting_confirmation" }), f)).toBe(true);
    expect(matchesFilters(task("T-2", { status: "in_progress" }), f)).toBe(false);
    expect(matchesFilters(task("T-2", { status: "in_progress" }), EMPTY_FILTERS)).toBe(true);
  });
});
