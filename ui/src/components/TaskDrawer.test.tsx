import { act, fireEvent, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TaskDrawer } from "./TaskDrawer";
import { TaskLink } from "./TaskLink";
import { FakeEventSource } from "@/test/fakeEventSource";
import { detail, event, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
});

const story = task("T-3", { kind: "story", title: "Sign-in form" });
const t5 = task("T-5", { parent: "T-3", title: "Form loses focus", description: "Hello **drawer**" });
const t7 = task("T-7", { parent: "T-3", title: "Another item" });

function backend() {
  return mockBackend({
    tasks: [story, t5, t7],
    details: { "T-3": detail(story, [event("created")], ["T-5", "T-7"]), "T-5": detail(t5), "T-7": detail(t7) },
  });
}

const url = () => screen.getByTestId("location").textContent;

function setup(initial: string) {
  backend();
  return renderWithApp(
    <>
      <button>before</button>
      <TaskLink id="T-7">open seven</TaskLink>
      <TaskDrawer />
    </>,
    initial,
  );
}

describe("TaskDrawer", () => {
  it("is closed without ?task=", () => {
    setup("/backlog");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it.each(["/backlog?task=abc", "/backlog?task=T-5%3Bdrop", "/backlog?task=", "/backlog?task=t-5"])("ignores a task parameter that is not an id (%s)", (initial) => {
    setup(initial);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("opens as a modal dialog with the task detail", async () => {
    setup("/backlog?task=T-5");
    const dialog = await screen.findByRole("dialog", { name: "Details of T-5" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(await within(dialog).findByText("drawer")).toBeInTheDocument();
    expect(within(dialog).getByRole("heading", { level: 2, name: "Form loses focus" })).toBeInTheDocument();
    expect(within(dialog).getByRole("link", { name: /Open full page/ })).toHaveAttribute("href", "/task/T-5");
  });

  it("moves focus into the drawer", async () => {
    setup("/backlog?task=T-5");
    await screen.findByRole("dialog");
    expect(screen.getByRole("button", { name: "Close" })).toHaveFocus();
  });

  it("closes with the Close button and keeps the other parameters", async () => {
    setup("/backlog?status=done&task=T-5&tag=ui");
    await screen.findByRole("dialog");
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(url()).toBe("/backlog?status=done&tag=ui");
  });

  it("closes with Escape and gives the focus back to what opened it", async () => {
    setup("/backlog");
    const opener = screen.getByRole("link", { name: "open seven" });
    await userEvent.click(opener);
    expect(url()).toBe("/backlog?task=T-7");
    await screen.findByRole("dialog", { name: "Details of T-7" });
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(url()).toBe("/backlog");
    expect(opener).toHaveFocus();
  });

  it("closes when the backdrop is clicked, not when the drawer is", async () => {
    setup("/backlog?task=T-5");
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(await within(dialog).findByRole("heading", { level: 2 }));
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    await userEvent.click(screen.getByTestId("drawer-backdrop"));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("keeps Tab inside the drawer", async () => {
    setup("/backlog?task=T-5");
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText("drawer");
    const focusable = [...dialog.querySelectorAll<HTMLElement>("a[href], button, input, select, textarea, [tabindex]:not([tabindex='-1'])")];
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    last.focus();
    await userEvent.tab();
    expect(first).toHaveFocus();
    await userEvent.tab({ shift: true });
    expect(last).toHaveFocus();
  });

  it("swaps its content when a link inside it points at another task", async () => {
    setup("/backlog?task=T-5");
    const dialog = await screen.findByRole("dialog", { name: "Details of T-5" });
    await userEvent.click(await within(dialog).findByRole("link", { name: /T-3 Sign-in form/ }));
    expect(url()).toBe("/backlog?task=T-3");
    expect(await screen.findByRole("dialog", { name: "Details of T-3" })).toBeInTheDocument();
    expect(await screen.findByRole("heading", { level: 2, name: "Sign-in form" })).toBeInTheDocument();
  });

  it("says when the task does not exist", async () => {
    setup("/backlog?task=T-404");
    expect(await within(await screen.findByRole("dialog")).findByRole("alert")).toHaveTextContent("Task T-404 was not found");
  });

  it("refreshes when something changes", async () => {
    const b = backend();
    renderWithApp(<TaskDrawer />, "/backlog?task=T-5");
    await screen.findByText("Form loses focus");
    b.details["T-5"] = detail({ ...t5, title: "Renamed live" });
    act(() => FakeEventSource.last.emit("change", "1"));
    expect(await screen.findByText("Renamed live")).toBeInTheDocument();
  });
});

describe("TaskLink", () => {
  it("opens the drawer on a plain click and keeps the other parameters", async () => {
    setup("/backlog?kind=bug&lane=role");
    await userEvent.click(screen.getByRole("link", { name: "open seven" }));
    expect(url()).toBe("/backlog?kind=bug&lane=role&task=T-7");
  });

  it("still points at the full page, for a new tab or a copy", () => {
    setup("/backlog");
    expect(screen.getByRole("link", { name: "open seven" })).toHaveAttribute("href", "/task/T-7");
  });

  it("leaves a click with a modifier key to the browser", () => {
    setup("/backlog");
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {}); // jsdom cannot navigate and says so
    const link = screen.getByRole("link", { name: "open seven" });
    for (const mod of [{ ctrlKey: true }, { metaKey: true }, { shiftKey: true }, { altKey: true }, { button: 1 }]) {
      fireEvent.click(link, mod);
    }
    expect(url()).toBe("/backlog");
    quiet.mockRestore();
  });

  it("navigates normally on the detail page itself (no drawer on top of it)", async () => {
    backend();
    renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskLink id="T-7">go seven</TaskLink>} />
      </Routes>,
      "/task/T-5",
    );
    await userEvent.click(screen.getByRole("link", { name: "go seven" }));
    expect(url()).toBe("/task/T-7");
  });
});
