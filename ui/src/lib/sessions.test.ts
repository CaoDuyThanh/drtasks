import { describe, expect, it } from "vitest";
import { session, task } from "@/test/fixtures";
import { isNotReceiving, rolesWithoutSession, sessionStateInfo, SESSION_STATES } from "./sessions";

describe("session states", () => {
  it("knows listening, busy, idle, offline, stalled and limited", () => {
    expect(SESSION_STATES.map((s) => [s.key, s.label])).toEqual([
      ["listening", "Listening"],
      ["busy", "Busy"],
      ["idle", "Idle"],
      ["offline", "Offline"],
      ["stalled", "Stalled"],
      ["limited", "Limit reached"],
    ]);
  });

  it("shows a state it does not know as neutral text", () => {
    const info = sessionStateInfo("on_fire");
    expect(info.label).toBe("on_fire");
    expect(info.group).toBe("todo");
  });

  it("warns only for a session that is neither listening nor busy", () => {
    expect(isNotReceiving("listening")).toBe(false);
    expect(isNotReceiving("busy")).toBe(false);
    expect(isNotReceiving("idle")).toBe(true);
    expect(isNotReceiving("stalled")).toBe(true);
    expect(isNotReceiving("limited")).toBe(false); // it has its own note: Limit reached, resets ...
    expect(isNotReceiving("on_fire")).toBe(false); // not known, so no claim is made
  });
});

describe("rolesWithoutSession", () => {
  const sessions = [session("dev-1", { role: "dev" }), session("rev-1", { role: "reviewer" })];

  it("lists a role that has queued todo items and no session, with the number of items", () => {
    const tasks = [
      task("T-1", { assignee_role: "frontend" }),
      task("T-2", { assignee_role: "frontend" }),
      task("T-3", { assignee_role: "frontend" }),
      task("T-4", { assignee_role: "dev" }),
    ];
    expect(rolesWithoutSession(tasks, sessions)).toEqual([{ project: "drtasks", role: "frontend", count: 3 }]);
  });

  it("does not list a role whose session exists, whatever the state of that session", () => {
    const tasks = [task("T-1", { assignee_role: "dev" })];
    for (const state of ["listening", "busy", "idle", "stalled"]) {
      expect(rolesWithoutSession(tasks, [session("dev-1", { state })])).toEqual([]);
    }
  });

  it("counts only todo work items with a role", () => {
    const tasks = [
      task("T-1", { assignee_role: "qa", status: "todo" }),
      task("T-2", { assignee_role: "qa", status: "blocked" }),
      task("T-3", { assignee_role: "qa", status: "in_progress" }),
      task("T-4", { assignee_role: "qa", status: "done" }),
      task("T-5", { assignee_role: "", status: "todo" }),
      task("T-6", { kind: "epic", assignee_role: "qa", status: "todo" }),
      task("T-7", { kind: "bug", assignee_role: "qa", status: "todo" }),
    ];
    expect(rolesWithoutSession(tasks, sessions)).toEqual([{ project: "drtasks", role: "qa", count: 2 }]);
  });

  it("works per project: a session only receives items of its own project", () => {
    const tasks = [task("T-1", { assignee_role: "dev", project: "website" }), task("T-2", { assignee_role: "dev", project: "drtasks" })];
    expect(rolesWithoutSession(tasks, sessions)).toEqual([{ project: "website", role: "dev", count: 1 }]);
  });

  it("orders by the number of items, then by role and project", () => {
    const tasks = [
      task("T-1", { assignee_role: "writer" }),
      task("T-2", { assignee_role: "qa" }),
      task("T-3", { assignee_role: "qa" }),
      task("T-4", { assignee_role: "designer" }),
    ];
    expect(rolesWithoutSession(tasks, []).map((r) => [r.role, r.count])).toEqual([
      ["qa", 2],
      ["designer", 1],
      ["writer", 1],
    ]);
  });

  it("is empty when nothing waits", () => {
    expect(rolesWithoutSession([], sessions)).toEqual([]);
    expect(rolesWithoutSession([task("T-1", { status: "done" })], [])).toEqual([]);
  });
});
