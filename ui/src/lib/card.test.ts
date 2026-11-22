import { describe, expect, it } from "vitest";
import { task } from "@/test/fixtures";
import { cardView } from "./card";

describe("cardView", () => {
  it("shows at most 3 tags and counts the rest", () => {
    expect(cardView(task("T-1", { tags: [] }))).toMatchObject({ visibleTags: [], extraTags: 0 });
    expect(cardView(task("T-1", { tags: ["a", "b", "c"] }))).toMatchObject({ visibleTags: ["a", "b", "c"], extraTags: 0 });
    const many = cardView(task("T-1", { tags: ["a", "b", "c", "d", "e"] }));
    expect(many.visibleTags).toEqual(["a", "b", "c"]);
    expect(many.hiddenTags).toEqual(["d", "e"]);
    expect(many.extraTags).toBe(2);
  });

  it("shows the review round count only when it is above zero", () => {
    expect(cardView(task("T-1")).rounds).toBe(0);
    expect(cardView(task("T-1", { review_rounds: 3 })).rounds).toBe(3);
  });

  it("takes the review round count from the task, and shows none when the server does not send it", () => {
    expect(cardView(task("T-1", { review_rounds: 2 })).rounds).toBe(2);
    expect(cardView(task("T-1", { review_rounds: undefined })).rounds).toBe(0);
  });

  it("shows the priority only when it is not the default", () => {
    expect(cardView(task("T-1", { priority: 0 })).priority).toBeNull();
    expect(cardView(task("T-1", { priority: 5 })).priority).toBe(5);
    expect(cardView(task("T-1", { priority: -2 })).priority).toBe(-2);
  });

  describe("sub-label", () => {
    it("names the review states that share the In review column, and only those", () => {
      expect(cardView(task("T-1", { status: "reviewing" })).subLabel).toBe("Reviewing");
      expect(cardView(task("T-1", { status: "in_review" })).subLabel).toBeNull();
      expect(cardView(task("T-1", { status: "done" })).subLabel).toBeNull();
    });

    it("shows the raw text of a status the UI does not know, since the column only says Other", () => {
      expect(cardView(task("T-1", { status: "waiting_for_legal" })).subLabel).toBe("waiting_for_legal");
    });
  });

  describe("blocked flag", () => {
    const flag = (status: string, blockedBy: string[]) => cardView(task("T-1", { status, blocked_by: blockedBy })).showBlockedFlag;

    it("is set for an item that is already running while a dependency is not done", () => {
      expect(flag("in_progress", ["T-4"])).toBe(true);
      expect(flag("reviewing", ["T-4"])).toBe(true);
      expect(flag("stalled", ["T-4"])).toBe(true);
      expect(flag("in_review", ["T-4"])).toBe(true);
    });

    it("is not set when nothing blocks it, or when the status already says so", () => {
      expect(flag("in_progress", [])).toBe(false);
      expect(flag("blocked", ["T-4"])).toBe(false);
      expect(flag("todo", ["T-4"])).toBe(false);
      expect(flag("done", ["T-4"])).toBe(false);
    });

    it("lists what blocks it", () => {
      expect(cardView(task("T-1", { status: "in_progress", blocked_by: ["T-4", "T-8"] })).blockedBy).toEqual(["T-4", "T-8"]);
    });
  });
});

describe("cardView: the status v2 markers", () => {
  const view = (over: Parameters<typeof task>[1]) => cardView(task("T-1", over));

  describe("unconfirmed", () => {
    it("is set for a working item whose branch and folder the person has not confirmed", () => {
      expect(view({ status: "in_progress", confirmed: false }).unconfirmed).toBe(true);
      expect(view({ status: "reviewing", confirmed: false }).unconfirmed).toBe(true);
    });

    it("is not set when it is confirmed, or when the server does not say (an older server)", () => {
      expect(view({ status: "in_progress", confirmed: true }).unconfirmed).toBe(false);
      expect(view({ status: "in_progress", confirmed: undefined }).unconfirmed).toBe(false);
    });

    it("is never set for a container: its in-progress status is computed and nobody confirms it", () => {
      for (const kind of ["epic", "feature", "story"]) {
        expect(view({ kind, status: "in_progress", confirmed: false }).unconfirmed, kind).toBe(false);
      }
    });

    it("is not set for items that nobody is working on", () => {
      for (const status of ["todo", "blocked", "stalled", "in_review", "done"]) {
        expect(view({ status, confirmed: false }).unconfirmed, status).toBe(false);
      }
    });
  });

  it("shows queued, received, and started delivery states", () => {
    expect(view({ status: "in_progress", confirmed: false }).deliveryState).toBe("queued");
    expect(view({ status: "reviewing", confirmed: false, received_at: "2026-11-17T10:00:00.000Z" }).deliveryState).toBe("received");
    expect(view({ status: "stalled", confirmed: true }).deliveryState).toBe("started");
  });

  describe("progress line", () => {
    const note = (text: string, status = "in_progress") => view({ status, last_progress: { note: text, at: "2026-11-17T10:00:00.000Z" } }).progress;

    it("is the latest note with its time", () => {
      expect(note("Writing the focus test")).toEqual({ text: "Writing the focus test", at: "2026-11-17T10:00:00.000Z" });
    });

    it("is one line of plain text: line breaks and spaces collapse, markdown is not interpreted", () => {
      expect(note("Step **one**\n\n- then `two`\n   three")?.text).toBe("Step **one** - then `two` three");
      expect(note('<img src=x onerror="alert(1)"> <script>alert(2)</script>')?.text).toBe('<img src=x onerror="alert(1)"> <script>alert(2)</script>');
    });

    it("is cut to 200 characters with an ellipsis", () => {
      const text = note("x".repeat(500))!.text;
      expect(text).toHaveLength(200);
      expect(text.endsWith("…")).toBe(true);
      expect(note("y".repeat(200))!.text).toBe("y".repeat(200));
    });

    it("is shown for an item being worked or stalled, not for one that is done or waiting", () => {
      for (const status of ["in_progress", "reviewing", "stalled"]) expect(note("n", status), status).not.toBeNull();
      for (const status of ["todo", "blocked", "in_review", "done"]) expect(note("n", status), status).toBeNull();
    });

    it("is absent without a note, with a blank note and on an older server", () => {
      expect(view({ status: "in_progress", last_progress: null }).progress).toBeNull();
      expect(view({ status: "in_progress", last_progress: undefined }).progress).toBeNull();
      expect(note("  \n ")).toBeNull();
    });
  });

  it("stalled is true for a stalled item only", () => {
    expect(view({ status: "stalled" }).stalled).toBe(true);
    for (const status of ["todo", "blocked", "in_progress", "in_review", "reviewing", "done"]) expect(view({ status }).stalled, status).toBe(false);
  });
});

describe("cardView: a blocked hand-in (T-118)", () => {
  it("marks an item in review that was handed in as blocked, and only that one", () => {
    expect(cardView(task("T-1", { status: "in_review", blocked: true })).blockedQuestion).toBe(true);
    expect(cardView(task("T-1", { status: "reviewing", blocked: true })).blockedQuestion).toBe(true);
    expect(cardView(task("T-1", { status: "in_review", blocked: false })).blockedQuestion).toBe(false);
    expect(cardView(task("T-1", { status: "in_review" })).blockedQuestion).toBe(false);
    expect(cardView(task("T-1", { status: "done", blocked: true })).blockedQuestion).toBe(false);
  });

  it("leaves the note-based marker of old BLOCKED: notes as it was", () => {
    const noted = task("T-1", { status: "in_progress", last_progress: { note: "BLOCKED: which table?", at: "2026-11-20T10:00:00.000Z" } });
    expect(cardView(noted).waitingForAnswer).toBe(true);
    expect(cardView(noted).blockedQuestion).toBe(false);
  });
});
