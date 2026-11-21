import { screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppRoutes } from "@/App";
import { within } from "@testing-library/react";
import { FakeEventSource } from "@/test/fakeEventSource";
import { session } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  vi.stubGlobal("EventSource", FakeEventSource);
  mockBackend();
});
afterEach(() => vi.unstubAllGlobals());

describe("home and backlog routes", () => {
  it("opens the Dashboard at /", async () => {
    renderWithApp(<AppRoutes />, "/");
    expect(await screen.findByRole("heading", { level: 1, name: "Dashboard" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "drtasks" })).toHaveAttribute("href", "/");
  });

  it("opens the Backlog at /backlog", async () => {
    renderWithApp(<AppRoutes />, "/backlog?status=done");
    expect(await screen.findByRole("heading", { level: 1, name: "Backlog" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Backlog" })).toHaveAttribute("aria-current", "page");
  });

  it("keeps the Sessions project filter and header project selector in sync", async () => {
    mockBackend({ sessions: [session("dev-1", { project: "drtasks" }), session("rev-1", { project: "website" })] });
    renderWithApp(<AppRoutes />, "/sessions");
    const bar = await screen.findByRole("search", { name: "Filter sessions" });
    const sessionProject = within(bar).getByLabelText("Project");
    const headerProject = screen.getByLabelText("Project", { selector: "select#header-project" });
    await screen.findByText("Showing 2 of 2 sessions");
    await userEvent.selectOptions(sessionProject, "website");
    expect(headerProject).toHaveValue("website");
    expect(screen.getByTestId("location")).toHaveTextContent("/sessions?project=website");
    await userEvent.selectOptions(headerProject, "drtasks");
    expect(sessionProject).toHaveValue("drtasks");
    expect(screen.getByText("Showing 1 of 2 sessions")).toBeInTheDocument();
  });
});
