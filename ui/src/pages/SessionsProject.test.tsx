import { screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Sessions } from "./Sessions";
import { FakeEventSource } from "@/test/fakeEventSource";
import { session, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
});
afterEach(() => vi.unstubAllGlobals());

describe("Sessions page with a project chosen", () => {
  it("lists only that project's sessions and warns only about its items, and says so when it has no sessions", async () => {
    const sessions = [session("dev-1", { project: "drtasks" }), session("web-1", { project: "website", role: "dev" })];
    // a `todo` item for role `reviewer` in each project, and no reviewer session anywhere
    const items = [
      task("T-1", { project: "drtasks", status: "todo", assignee_role: "reviewer" }),
      task("T-2", { project: "website", status: "todo", assignee_role: "designer" }),
    ];
    mockBackend({ sessions, tasks: items });
    const { unmount } = renderWithApp(<Sessions />, "/sessions?project=drtasks");
    expect(await screen.findByRole("list", { name: "Sessions" })).toBeInTheDocument();
    const list = screen.getByRole("list", { name: "Sessions" });
    expect(within(list).getByTestId("session-dev-1")).toBeInTheDocument();
    expect(within(list).queryByTestId("session-web-1")).not.toBeInTheDocument();
    const warnings = await screen.findByRole("region", { name: "Roles without a session" });
    expect(warnings).toHaveTextContent("1 item waits for role reviewer");
    expect(warnings).not.toHaveTextContent("designer");
    unmount();

    // a project with no sessions shows the empty state, not an error
    mockBackend({ sessions, tasks: items });
    renderWithApp(<Sessions />, "/sessions?project=nowhere");
    expect(await screen.findByText(/No session is registered in project/)).toHaveTextContent("nowhere");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
