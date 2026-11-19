// `waitingSentence`: the line that says why a queued item is not handed out. For a review (T-60) it
// names the reviewer role, the pinned agent or the implementer that is the only eligible session.
import { describe, expect, it } from "vitest";
import type { Waiting } from "@/lib/api";
import { waitingSentence } from "@/lib/limits";

const at = Date.parse("2026-11-19T12:00:00.000Z");

function waiting(reason: string, extra: Partial<Waiting> = {}): Waiting {
  return { reason, role: "qa", agent: null, first_reset: null, pin_drops_at: null, ...extra };
}

describe("waitingSentence for a review", () => {
  it("says no reviewer of the role is connected", () => {
    expect(waitingSentence(waiting("no_reviewer_connected"), at)).toBe("Waiting: no reviewer of role qa is connected");
  });

  it("says the reviewers are busy, without any alarm wording", () => {
    expect(waitingSentence(waiting("all_reviewers_busy"), at)).toBe("Waiting: all reviewers of role qa are busy");
  });

  it("names the pinned agent when it is not connected or busy", () => {
    expect(waitingSentence(waiting("pinned_not_connected", { agent: "rev-1" }), at)).toBe(
      "Waiting: pinned agent rev-1 is not connected",
    );
    expect(waitingSentence(waiting("pinned_busy", { agent: "rev-1" }), at)).toBe("Waiting: pinned agent rev-1 is busy");
  });

  it("says the only reviewer is the implementer", () => {
    expect(waitingSentence(waiting("only_implementer", { agent: "dev-1" }), at)).toBe(
      "Waiting: only reviewer is the implementer (dev-1)",
    );
  });
});
