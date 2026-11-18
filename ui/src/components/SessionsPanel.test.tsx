import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SessionsPanel } from "./SessionsPanel";
import { FakeEventSource } from "@/test/fakeEventSource";
import { session, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function wide(matches: boolean) {
  vi.stubGlobal("matchMedia", (q: string) => ({ matches: matches && q.includes("min-width"), media: q, addEventListener: () => {}, removeEventListener: () => {} }));
}

const data = () => ({
  sessions: [
    session("dev-1", { state: "listening" }),
    session("dev-2", { state: "busy", held: ["T-5"] }),
    session("dev-3", { state: "idle", display_name: "Frontend" }),
  ],
  tasks: [task("T-5", { title: "Form loses focus" }), task("T-9", { assignee_role: "qa" })],
  heldSince: { "T-5": "2026-11-17T11:00:00.000Z" },
});

describe("SessionsPanel", () => {
  it("is a complementary landmark with a compact list of the sessions", async () => {
    wide(true);
    mockBackend(data());
    renderWithApp(<SessionsPanel />);
    const panel = screen.getByRole("complementary", { name: "Sessions" });
    expect(await within(panel).findByText("dev-1")).toBeInTheDocument();
    expect(within(panel).getByText("Listening")).toBeInTheDocument();
    expect(within(panel).getByText("Busy")).toBeInTheDocument();
    expect(within(panel).getByText("Idle")).toBeInTheDocument();
    expect(within(panel).getByText("Frontend")).toBeInTheDocument();
    expect(within(panel).getByRole("link", { name: "T-5" })).toHaveAttribute("href", "/task/T-5");
    expect(within(panel).getByRole("link", { name: "All sessions" })).toHaveAttribute("href", "/sessions");
  });

  it("flags the roles that wait for a session", async () => {
    wide(true);
    mockBackend(data());
    renderWithApp(<SessionsPanel />);
    expect(await screen.findByText(/1 item waits for role qa/)).toBeInTheDocument();
  });

  it("is open on a wide screen and closed on a narrow one, until the person chooses", async () => {
    wide(true);
    mockBackend(data());
    const first = renderWithApp(<SessionsPanel />);
    expect(screen.getByRole("button", { name: "Hide sessions" })).toHaveAttribute("aria-expanded", "true");
    first.unmount();

    wide(false);
    renderWithApp(<SessionsPanel />);
    expect(screen.getByRole("button", { name: "Show sessions" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("dev-1")).not.toBeInTheDocument();
  });

  it("collapses and expands with its button, and remembers the choice", async () => {
    wide(true);
    mockBackend(data());
    const first = renderWithApp(<SessionsPanel />);
    await screen.findByText("dev-1");
    await userEvent.click(screen.getByRole("button", { name: "Hide sessions" }));
    expect(screen.queryByText("dev-1")).not.toBeInTheDocument();
    expect(localStorage.getItem("drtasks-sessions-panel")).toBe("closed");
    first.unmount();

    renderWithApp(<SessionsPanel />); // a new page load: still closed although the screen is wide
    expect(screen.getByRole("button", { name: "Show sessions" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Show sessions" }));
    expect(await screen.findByText("dev-1")).toBeInTheDocument();
    expect(localStorage.getItem("drtasks-sessions-panel")).toBe("open");
  });

  it("shows the number of sessions even when collapsed", async () => {
    wide(false);
    mockBackend(data());
    renderWithApp(<SessionsPanel />);
    expect(screen.getByRole("button", { name: "Show sessions" })).toBeInTheDocument();
    await waitFor(() => expect(screen.getByTestId("sessions-count")).toHaveTextContent("3"));
  });

  it("names the collapsed button with the words it shows, so the label matches the visible text", async () => {
    wide(false);
    mockBackend(data());
    renderWithApp(<SessionsPanel />);
    const button = screen.getByRole("button", { name: "Show sessions" });
    const visible = [...button.childNodes]
      .filter((n) => n.nodeType === Node.ELEMENT_NODE && (n as Element).getAttribute("aria-hidden") !== "true")
      .map((n) => n.textContent?.trim())
      .filter(Boolean)
      .join(" ");
    expect(visible).toBe("Sessions");
    expect("Show sessions".toLowerCase()).toContain(visible.toLowerCase());
    expect(button).not.toHaveTextContent("3"); // the number is not inside the button
  });

  it("works when localStorage throws", async () => {
    wide(true);
    mockBackend(data());
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    renderWithApp(<SessionsPanel />);
    await userEvent.click(screen.getByRole("button", { name: "Hide sessions" }));
    expect(screen.getByRole("button", { name: "Show sessions" })).toBeInTheDocument();
    vi.restoreAllMocks();
  });

  it("says when nothing is registered", async () => {
    wide(true);
    mockBackend({ sessions: [] });
    renderWithApp(<SessionsPanel />);
    expect(await screen.findByText(/No sessions/)).toBeInTheDocument();
  });
});
