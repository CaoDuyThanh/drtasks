import { describe, expect, it } from "vitest";
import { event } from "@/test/fixtures";
import { eventLabel, groupTimeline } from "./events";

const kinds = (items: ReturnType<typeof groupTimeline>) =>
  items.map((i) => (i.type === "event" ? i.event.kind : `round ${i.round} [${i.events.map((e) => e.kind).join(",")}] ${i.outcome}`));

describe("eventLabel", () => {
  it("names the kinds the server writes", () => {
    expect(eventLabel("created")).toBe("Created");
    expect(eventLabel("assigned")).toBe("Assigned");
    expect(eventLabel("started")).toBe("Started");
    expect(eventLabel("completed")).toBe("Completed");
    expect(eventLabel("rejected")).toBe("Rejected");
    expect(eventLabel("blocked")).toBe("Blocked: question");
    expect(eventLabel("answered")).toBe("Answered");
    expect(eventLabel("approved")).toBe("Approved");
    expect(eventLabel("reopened")).toBe("Reopened");
    expect(eventLabel("released")).toBe("Released");
    expect(eventLabel("tagged")).toBe("Tag added");
    expect(eventLabel("untagged")).toBe("Tag removed");
    expect(eventLabel("pinned")).toBe("Pinned");
    expect(eventLabel("unpinned")).toBe("Unpinned");
    expect(eventLabel("priority")).toBe("Priority changed");
    expect(eventLabel("depends")).toBe("Dependency added");
    expect(eventLabel("undepends")).toBe("Dependency removed");
    expect(eventLabel("review_assigned")).toBe("Review assigned");
    expect(eventLabel("review_released")).toBe("Review released");
    expect(eventLabel("unready")).toBe("Returned to backlog");
    expect(eventLabel("rated", JSON.stringify({ old: null, new: 8 }))).toBe("Rated 8/10");
    expect(eventLabel("progress")).toBe("Progress note");
    expect(eventLabel("ping")).toBe("Ping sent");
  });

  it("makes a readable label of a kind it does not know", () => {
    expect(eventLabel("waiting_for_legal")).toBe("Waiting for legal");
    expect(eventLabel("x")).toBe("X");
    expect(eventLabel("")).toBe("Event");
  });
});

describe("groupTimeline", () => {
  it("keeps events that are not part of a review as they are, in order", () => {
    const items = groupTimeline([event("created"), event("tagged"), event("assigned"), event("started")]);
    expect(kinds(items)).toEqual(["created", "tagged", "assigned", "started"]);
  });

  it("groups a completion with its rejection into round 1, and the rework into the next round", () => {
    const items = groupTimeline([
      event("created"),
      event("assigned"),
      event("started"),
      event("completed", { text: "first try" }),
      event("review_assigned"),
      event("rejected", { text: "fix x" }),
      event("assigned"),
      event("started"),
      event("completed", { text: "second try" }),
      event("approved"),
    ]);
    expect(kinds(items)).toEqual([
      "created",
      "assigned",
      "started",
      "round 1 [completed,review_assigned,rejected] rejected",
      "assigned",
      "started",
      "round 2 [completed,approved] approved",
    ]);
  });

  it("an item that waits for its verdict has an open round", () => {
    expect(kinds(groupTimeline([event("started"), event("completed")]))).toEqual(["started", "round 1 [completed] open"]);
  });

  it("a second completion without a verdict starts a new round", () => {
    expect(kinds(groupTimeline([event("completed"), event("released"), event("completed"), event("approved")]))).toEqual([
      "round 1 [completed,released] open",
      "round 2 [completed,approved] approved",
    ]);
  });

  it("a verdict without a completion before it stays an ordinary event", () => {
    expect(kinds(groupTimeline([event("approved")]))).toEqual(["approved"]);
  });

  it("handles no events", () => {
    expect(groupTimeline([])).toEqual([]);
  });
});

describe("groupTimeline: a blocked hand-in is not a review round (T-118)", () => {
  it("keeps the question and its answer as plain events between the rounds", () => {
    const items = groupTimeline([
      event("completed", { text: "first" }),
      event("rejected", { text: "fix x" }),
      event("blocked", { text: "which table?" }),
      event("answered", { text: "use users" }),
      event("completed", { text: "second" }),
      event("approved"),
    ]);
    expect(kinds(items)).toEqual([
      "round 1 [completed,rejected] rejected",
      "blocked",
      "answered",
      "round 2 [completed,approved] approved",
    ]);
  });
});
