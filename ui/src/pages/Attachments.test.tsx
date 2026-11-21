// Attachments: files and images that belong to an item. An image is shown inline by a markdown
// reference `![alt](attachment:name.png)` that resolves against THE ITEM'S OWN attachments by name;
// remote images are still never loaded; the UI is read-only.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Backlog } from "./Backlog";
import { Kanban } from "./Kanban";
import { Markdown } from "@/components/Markdown";
import { TaskDetail } from "@/components/TaskDetail";
import type { Attachment, Task } from "@/lib/api";
import { eventLabel } from "@/lib/events";
import { formatBytes } from "@/lib/format";
import { FakeEventSource } from "@/test/fakeEventSource";
import { detail, event, task } from "@/test/fixtures";
import { mockBackend } from "@/test/mockApi";
import { renderWithApp } from "@/test/render";

beforeEach(() => {
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  localStorage.clear();
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const att = (id: number, name: string, over: Partial<Attachment> = {}): Attachment => ({
  id,
  name,
  size: 2048,
  mime: "image/png",
  kind: "image",
  created_at: "2026-11-17T09:00:00.000Z",
  by: null,
  ...over,
});
const SHOT = att(7, "login screen.png");
const LOG = att(9, "run.log", { kind: "file", mime: "text/plain", size: 14 });

function md(text: string, attachments?: Attachment[]) {
  return render(
    <MemoryRouter>
      <Markdown attachments={attachments}>{text}</Markdown>
    </MemoryRouter>,
  );
}

describe("formatBytes", () => {
  it.each([
    [0, "0 B"],
    [14, "14 B"],
    [1023, "1023 B"],
    [1024, "1.0 KiB"],
    [2048, "2.0 KiB"],
    [1536, "1.5 KiB"],
    [5 * 1024 * 1024, "5.0 MiB"],
    [3 * 1024 * 1024 * 1024, "3.0 GiB"],
  ])("%d is %s", (n, text) => {
    expect(formatBytes(n)).toBe(text);
  });
});

describe("an image of the item in markdown", () => {
  it("is shown inline, from the server, lazily, at most as wide as the text, with its alt text as the accessible name", () => {
    const { container } = md("![login screen](attachment:login%20screen.png)", [SHOT, LOG]);
    const img = screen.getByRole("img", { name: "login screen" });
    expect(img).toHaveAttribute("src", "/ui/files/7");
    expect(img).toHaveAttribute("loading", "lazy");
    expect(img.className).toMatch(/max-w-full/);
    expect(img.className).toMatch(/h-auto/);
    // it opens the full image in a new tab
    const link = img.closest("a")!;
    expect(link).toHaveAttribute("href", "/ui/files/7");
    expect(link).toHaveAttribute("target", "_blank");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(container.innerHTML).not.toContain("attachment:");
  });

  it("resolves a name by its percent-encoding, exactly, and falls back to the name when the alt text is empty", () => {
    md("![](attachment:login%20screen.png)", [SHOT]);
    expect(screen.getByRole("img", { name: "login screen.png" })).toHaveAttribute("src", "/ui/files/7");
  });

  it("resolves names with other characters", () => {
    md("![a](attachment:r%C3%A9sum%C3%A9%20%281%29.png) ![b](attachment:plain.gif)", [att(1, "résumé (1).png"), att(2, "plain.gif", { mime: "image/gif" })]);
    expect(screen.getByRole("img", { name: "a" })).toHaveAttribute("src", "/ui/files/1");
    expect(screen.getByRole("img", { name: "b" })).toHaveAttribute("src", "/ui/files/2");
  });

  it("the name is matched exactly: case matters, and another item's file is never found", () => {
    md("![x](attachment:LOGIN%20SCREEN.png) ![y](attachment:other.png)", [SHOT]);
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(screen.getAllByText("attachment not found")).toHaveLength(2);
  });

  it("an attachment that does not resolve shows its alt text and a small 'attachment not found'", () => {
    const { container } = md("see ![the screen](attachment:missing.png) here", [SHOT]);
    expect(screen.getByText("the screen")).toBeInTheDocument();
    expect(screen.getByText("attachment not found")).toBeInTheDocument();
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
    expect(container.querySelector("[src], [href]")).toBeNull();
  });

  it("a malformed escape does not crash and is not found", () => {
    md("![bad](attachment:%E0%A4%A) ![worse](attachment:%)", [SHOT]);
    expect(screen.getAllByText("attachment not found")).toHaveLength(2);
  });

  it("a reference that resolves to a file that is not an image is its alt text plus a download link", () => {
    const { container } = md("![the log](attachment:run.log)", [SHOT, LOG]);
    expect(container.querySelector("img")).toBeNull();
    const link = screen.getByRole("link", { name: /the log/ });
    expect(link).toHaveAttribute("href", "/ui/files/9");
    expect(link).toHaveAttribute("download", "run.log");
    expect(link).toHaveTextContent("14 B");
  });

  it("outside the markdown of an item (no attachments given) `attachment:` is not understood: the alt text, nothing else", () => {
    const { container } = md("![the screen](attachment:login%20screen.png) and [a file](attachment:run.log)");
    expect(container.querySelector("img, a, [src], [href]")).toBeNull();
    expect(screen.getByText("the screen")).toBeInTheDocument();
    expect(screen.getByText("a file")).toBeInTheDocument();
    expect(container.innerHTML).not.toContain("attachment:");
  });

  it("a link to an attachment is a download link (an image opens in a new tab), and an unresolved one is text", () => {
    md("[the log](attachment:run.log), [the shot](attachment:login%20screen.png), [gone](attachment:gone.txt)", [SHOT, LOG]);
    expect(screen.getByRole("link", { name: "the log" })).toHaveAttribute("download", "run.log");
    const shot = screen.getByRole("link", { name: "the shot" });
    expect(shot).toHaveAttribute("href", "/ui/files/7");
    expect(shot).toHaveAttribute("target", "_blank");
    expect(screen.getByText("gone")).toBeInTheDocument();
    expect(screen.getByText("attachment not found")).toBeInTheDocument();
  });

  it("a broken image falls back to its alt text", () => {
    md("![the screen](attachment:login%20screen.png)", [SHOT]);
    fireEvent.error(screen.getByRole("img", { name: "the screen" }));
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(screen.getByText("the screen")).toBeInTheDocument();
  });

  it("a hostile file name or alt text stays text: the address is made from the number only", () => {
    const evil = att(3, 'x" onerror="alert(1)');
    const { container } = md('![<script>alert(1)</script>](attachment:x%22%20onerror%3D%22alert%281%29) <img src="attachment:x" onerror="alert(2)">', [evil]);
    expect(container.querySelector("script")).toBeNull();
    const img = container.querySelector("img")!;
    expect(img.getAttribute("src")).toBe("/ui/files/3");
    for (const el of container.querySelectorAll("*")) for (const a of el.getAttributeNames()) expect(a).not.toMatch(/^on/i);
    expect(container.querySelectorAll("img")).toHaveLength(1); // the raw <img> was dropped
    expect(img.getAttribute("alt")).toBe("<script>alert(1)</script>");
  });

  it("`attachment:` followed by something else is not found and never becomes a javascript: or remote address", () => {
    const { container } = md("![x](attachment:javascript:alert(1)) ![y](attachment://evil.example/x.png) ![z](attachment:)", [SHOT]);
    expect(container.querySelector("img, a")).toBeNull();
    expect(container.innerHTML).not.toMatch(/javascript:|evil\.example/);
  });

  it("remote images are still never loaded", () => {
    const { container } = md("![remote](https://evil.example/pixel.png) ![r2](http://evil.example/t.gif)", [SHOT]);
    expect(container.querySelector("img, [src]")).toBeNull();
    for (const l of screen.getAllByRole("link")) expect(l).toHaveAttribute("rel", "noopener noreferrer");
  });
});

describe("the detail", () => {
  function page(t: Task, events = [event("created")]) {
    mockBackend({ tasks: [t], details: { [t.id]: detail(t, events) } });
    return renderWithApp(
      <Routes>
        <Route path="/task/:id" element={<TaskDetail id={t.id} />} />
      </Routes>,
      `/task/${t.id}`,
    );
  }

  it("has an Attachments section: images as thumbnails that open the full image in a new tab, files as downloads with name, size and type", async () => {
    page(task("T-1", { title: "With files", attachments: [SHOT, LOG, att(11, "doc.pdf", { kind: "file", mime: "application/pdf", size: 3 * 1024 * 1024 })] }));
    const heading = await screen.findByRole("heading", { name: "Attachments" });
    const section = heading.closest("section")!;
    const list = within(section).getByRole("list", { name: "Attachments" });
    const items = within(list).getAllByRole("listitem");
    expect(items).toHaveLength(3);
    // image: a thumbnail inside a link to the full image
    const thumb = within(items[0]).getByRole("img", { name: "login screen.png" });
    expect(thumb).toHaveAttribute("src", "/ui/files/7");
    expect(thumb).toHaveAttribute("loading", "lazy");
    const open = thumb.closest("a")!;
    expect(open).toHaveAttribute("href", "/ui/files/7");
    expect(open).toHaveAttribute("target", "_blank");
    expect(open).toHaveAttribute("rel", "noopener noreferrer");
    expect(items[0]).toHaveTextContent("login screen.png");
    expect(items[0]).toHaveTextContent("2.0 KiB");
    // files: a download link with the name, and the size and type as text
    const log = within(items[1]).getByRole("link", { name: "run.log" });
    expect(log).toHaveAttribute("href", "/ui/files/9");
    expect(log).toHaveAttribute("download", "run.log");
    expect(log).not.toHaveAttribute("target");
    expect(items[1]).toHaveTextContent("14 B");
    expect(items[1]).toHaveTextContent("text/plain");
    expect(items[1].querySelector("img")).toBeNull();
    expect(items[2]).toHaveTextContent("3.0 MiB");
    expect(items[2]).toHaveTextContent("application/pdf");
    // keyboard operable: every link can be reached with Tab
    for (const a of within(list).getAllByRole("link")) expect(a).not.toHaveAttribute("tabindex", "-1");
  });

  it("shows who attached a file when a session did", async () => {
    page(task("T-1", { title: "A", attachments: [att(1, "log.txt", { kind: "file", mime: "text/plain", by: "dev-2" })] }));
    expect(await screen.findByRole("list", { name: "Attachments" })).toHaveTextContent("dev-2");
  });

  it("has no Attachments section for an item without files", async () => {
    page(task("T-1", { title: "None" }));
    await screen.findByTestId("detail-header");
    expect(screen.queryByRole("heading", { name: "Attachments" })).not.toBeInTheDocument();
  });

  it("a hostile name is text, and a broken thumbnail falls back to the name", async () => {
    const { container } = page(task("T-1", { title: "A", attachments: [att(5, '<img src=x onerror="alert(1)">.png')] }));
    const list = await screen.findByRole("list", { name: "Attachments" });
    expect(container.querySelector("img[onerror]")).toBeNull();
    expect(list).toHaveTextContent('<img src=x onerror="alert(1)">.png');
    fireEvent.error(within(list).getByRole("img"));
    expect(within(list).queryByRole("img")).not.toBeInTheDocument();
    expect(list).toHaveTextContent("png");
  });

  it("resolves the item's attachments in the description, acceptance criteria, feedback, comments, notes and cancel reason", async () => {
    const ref = "![shot](attachment:login%20screen.png)";
    const t = task("T-1", {
      title: "A",
      status: "cancelled",
      description: `Description ${ref}`,
      acceptance: `1. Acceptance ${ref}`,
      cancel_reason: `Dropped ${ref}`,
      cancelled_at: "2026-11-17T10:00:00.000Z",
      attachments: [SHOT],
    });
    const { container } = page(t, [
      event("created"),
      event("completed", { session: "dev-1", text: `Feedback ${ref}` }),
      event("rejected", { session: "rev-1", text: `Comment ${ref}` }),
      event("note", { to: "dev-1", delivery: "delivered", delivered_at: "2026-11-17T10:00:00.000Z", text: `Note ${ref}` }),
    ]);
    await screen.findByTestId("detail-header");
    // the section lists it once, and each text shows it inline
    await waitFor(() => expect(container.querySelectorAll("img[src='/ui/files/7']").length).toBeGreaterThanOrEqual(6));
    expect(container.innerHTML).not.toContain("attachment:");
  });

  it("an image of ANOTHER item is not shown: the reference resolves against this item only", async () => {
    const mine = task("T-1", { title: "Mine", description: "![theirs](attachment:theirs.png)", attachments: [att(1, "mine.png")] });
    const other = task("T-2", { title: "Other", attachments: [att(2, "theirs.png")] });
    mockBackend({ tasks: [mine, other], details: { "T-1": detail(mine) } });
    renderWithApp(<Routes><Route path="/task/:id" element={<TaskDetail id="T-1" />} /></Routes>, "/task/T-1");
    await screen.findByTestId("detail-header");
    expect(screen.queryByRole("img", { name: "theirs" })).not.toBeInTheDocument();
    expect(screen.getByText("attachment not found")).toBeInTheDocument();
  });

  it("the history shows when a file was attached and removed", async () => {
    page(task("T-1", { title: "A" }), [
      event("created"),
      event("attached", { session: "dev-1", text: "shot.png (image/png, 2008 bytes)" }),
      event("removed", { session: "dev-1", text: "shot.png" }),
    ]);
    const list = await screen.findByRole("list", { name: "Timeline" });
    expect(list).toHaveTextContent("Attached");
    expect(list).toHaveTextContent("shot.png (image/png, 2008 bytes)");
    expect(list).toHaveTextContent("Attachment removed");
    expect(eventLabel("attached")).toBe("Attached");
    expect(eventLabel("removed")).toBe("Attachment removed");
  });

  it("there is no upload control: the UI stays read-only", async () => {
    const { container } = page(task("T-1", { title: "A", attachments: [SHOT] }));
    await screen.findByRole("list", { name: "Attachments" });
    expect(container.querySelector("input[type=file], input, textarea, [contenteditable]")).toBeNull();
    expect(screen.queryByRole("button", { name: /attach|upload|remove|delete/i })).not.toBeInTheDocument();
  });

  it("an open detail shows a new attachment through the change stream", async () => {
    const t = task("T-1", { title: "A" });
    const backend = mockBackend({ tasks: [t], details: { "T-1": detail(t) } });
    renderWithApp(<Routes><Route path="/task/:id" element={<TaskDetail id="T-1" />} /></Routes>, "/task/T-1");
    await screen.findByTestId("detail-header");
    expect(screen.queryByRole("list", { name: "Attachments" })).not.toBeInTheDocument();
    act(() => {
      FakeEventSource.last.open();
      FakeEventSource.last.emit("hello", "0");
    });
    const after = task("T-1", { title: "A", attachments: [SHOT] });
    backend.tasks = [after];
    backend.details["T-1"] = detail(after, [event("created"), event("attached", { text: "login screen.png (image/png, 2048 bytes)" })]);
    act(() => FakeEventSource.last.emit("change", "1"));
    expect(await screen.findByRole("list", { name: "Attachments" })).toHaveTextContent("login screen.png");
  });
});

describe("the paperclip", () => {
  it("shows in the backlog with the count and a text alternative, and only for an item that has files", async () => {
    mockBackend({
      tasks: [
        task("T-1", { title: "Three files", attachments: [att(1, "a.png"), att(2, "b.png"), att(3, "c.log", { kind: "file" })] }),
        task("T-2", { title: "One file", attachments: [att(4, "d.png")] }),
        task("T-3", { title: "No files" }),
      ],
    });
    renderWithApp(<Backlog />, "/backlog");
    const grid = await screen.findByRole("treegrid");
    const rows = within(grid).getAllByRole("row");
    const row = (title: string) => rows.find((r) => r.textContent?.includes(title))!;
    const three = within(row("Three files")).getByTestId("attachment-count");
    expect(three).toHaveTextContent("3 attachments");
    expect(within(three).getByText("3", { selector: "[aria-hidden]" })).toBeInTheDocument();
    expect(within(row("One file")).getByTestId("attachment-count")).toHaveTextContent("1 attachment");
    expect(within(row("One file")).getByTestId("attachment-count")).not.toHaveTextContent("1 attachments");
    expect(within(row("No files")).queryByTestId("attachment-count")).not.toBeInTheDocument();
    // it is not a column: the chooser still has its columns
    await userEvent.click(screen.getByRole("button", { name: /^Columns/ }));
    expect(screen.getByRole("group", { name: /^Columns \d+ of 21$/ })).toBeInTheDocument();
  });

  it("shows on the board card too", async () => {
    mockBackend({
      tasks: [task("T-1", { title: "With files", status: "todo", attachments: [att(1, "a.png"), att(2, "b.png")] }), task("T-2", { title: "Without", status: "todo" })],
    });
    renderWithApp(<Kanban />, "/backlog");
    await screen.findByText("With files");
    const counts = screen.getAllByTestId("attachment-count");
    expect(counts).toHaveLength(1);
    expect(counts[0]).toHaveTextContent("2 attachments");
  });
});
