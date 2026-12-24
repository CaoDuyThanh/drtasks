import { useState } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { task } from "@/test/fixtures";
import { TagFilter } from "./TagFilter";

describe("TagFilter", () => {
  it("offers only tags from the selected project, or all tags without a project", async () => {
    const user = userEvent.setup();
    const tasks = [
      task("T-a", { project: "alpha", tags: ["alpha-00", "alpha-01", "alpha-02", "alpha-03", "alpha-04", "alpha-05", "alpha-06", "alpha-07", "alpha-08", "alpha-09"] }),
      task("T-b", { project: "beta", tags: ["beta-tag"] }),
    ];
    const onChange = vi.fn();
    const { rerender } = render(<TagFilter tasks={tasks} project="alpha" selected={[]} onChange={onChange} />);

    expect(screen.getByRole("button", { name: "alpha-00" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "beta-tag" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /More tags/ })).not.toBeInTheDocument();

    rerender(<TagFilter tasks={tasks} project="" selected={[]} onChange={onChange} />);
    await user.click(screen.getByRole("button", { name: /More tags/ }));
    expect(screen.getByRole("option", { name: "beta-tag" })).toBeInTheDocument();
  });

  it("shows at most ten unselected pills alphabetically and reports the remaining count", async () => {
    const tasks = [task("T-1", { tags: Array.from({ length: 13 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    const { unmount } = render(<TagFilter tasks={tasks} project="" selected={[]} onChange={vi.fn()} />);

    const group = screen.getByRole("group", { name: "Tags" });
    const visible = within(group).getAllByRole("button", { name: /^tag-/ }).map((button) => button.textContent);
    expect(visible).toEqual(["tag-00", "tag-01", "tag-02", "tag-03", "tag-04", "tag-05", "tag-06", "tag-07", "tag-08", "tag-09"]);
    expect(screen.getByRole("button", { name: "More tags (3)" })).toBeInTheDocument();
    expect(within(group).getByRole("button", { name: "More tags (3)" })).toBeInTheDocument();

    const ten = [task("T-2", { tags: Array.from({ length: 10 }, (_, i) => `tag-${i}`) })];
    unmount();
    render(<TagFilter tasks={ten} project="" selected={[]} onChange={vi.fn()} />);
    expect(screen.queryByRole("button", { name: /More tags/ })).not.toBeInTheDocument();
  });

  it("keeps selected hidden tags visible, lets users add and remove several", async () => {
    const user = userEvent.setup();
    const tasks = [task("T-1", { tags: Array.from({ length: 12 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    const onChange = vi.fn();
    function Harness() {
      const [selected, setSelected] = useState<string[]>([]);
      return <TagFilter tasks={tasks} project="" selected={selected} onChange={(next) => { onChange(next); setSelected(next); }} />;
    }
    render(<Harness />);

    await user.click(screen.getByRole("button", { name: "More tags (2)" }));
    await user.click(screen.getByRole("option", { name: "tag-10" }));
    expect(onChange).toHaveBeenLastCalledWith(["tag-10"]);
    expect(screen.getByRole("button", { name: "tag-10" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "More tags (1)" })).toBeInTheDocument();
    await user.click(screen.getByRole("option", { name: "tag-11" }));
    expect(screen.getByRole("button", { name: "tag-10" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "tag-11" })).toHaveAttribute("aria-pressed", "true");
    await user.click(screen.getByRole("button", { name: "tag-10" }));
    expect(screen.queryByRole("button", { name: "tag-10" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "More tags (1)" })).toBeInTheDocument();
  });

  it("keeps a selected tag absent from the project visible and removable", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    render(<TagFilter tasks={[task("T-1", { project: "alpha", tags: ["alpha"] })]} project="alpha" selected={["shared-link"]} onChange={onChange} />);

    await user.click(screen.getByRole("button", { name: "shared-link" }));
    expect(onChange).toHaveBeenCalledWith([]);
    expect(screen.queryByRole("button", { name: /More tags/ })).not.toBeInTheDocument();
  });

  it("searches the remaining tags and Escape closes the list and restores focus", async () => {
    const user = userEvent.setup();
    const tasks = [task("T-1", { tags: Array.from({ length: 12 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    render(<TagFilter tasks={tasks} project="" selected={[]} onChange={vi.fn()} />);
    const trigger = screen.getByRole("button", { name: "More tags (2)" });

    await user.click(trigger);
    const search = screen.getByRole("textbox", { name: "Search tags" });
    await user.type(search, "11");
    expect(screen.getByRole("option", { name: "tag-11" })).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: "tag-10" })).not.toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("textbox", { name: "Search tags" })).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("closes on outside pointer and leaves focus on the outside control", async () => {
    const user = userEvent.setup();
    const tasks = [task("T-1", { tags: Array.from({ length: 12 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    render(<><TagFilter tasks={tasks} project="" selected={[]} onChange={vi.fn()} /><button>Outside</button></>);
    await user.click(screen.getByRole("button", { name: "More tags (2)" }));
    const outside = screen.getByRole("button", { name: "Outside" });
    fireEvent.pointerDown(outside);
    await user.click(outside);
    expect(screen.queryByRole("textbox", { name: "Search tags" })).not.toBeInTheDocument();
    expect(outside).toHaveFocus();
  });

  it("closes when focus tabs out in either direction", async () => {
    const user = userEvent.setup();
    const tasks = [task("T-1", { tags: Array.from({ length: 12 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    render(<><button>Before tags</button><TagFilter tasks={tasks} project="" selected={[]} onChange={vi.fn()} /><button>After tags</button></>);
    const trigger = screen.getByRole("button", { name: "More tags (2)" });
    await user.click(trigger);
    screen.getByRole("button", { name: "tag-00" }).focus();
    await user.tab({ shift: true });
    await waitFor(() => expect(screen.queryByRole("textbox", { name: "Search tags" })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Before tags" })).toHaveFocus();
    await user.click(trigger);
    screen.getByRole("option", { name: "tag-11" }).focus();
    await user.tab();
    await waitFor(() => expect(screen.queryByRole("textbox", { name: "Search tags" })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "After tags" })).toHaveFocus();
  });

  it("handles Escape from the trigger and returns focus to the trigger", async () => {
    const user = userEvent.setup();
    const tasks = [task("T-1", { tags: Array.from({ length: 12 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    render(<TagFilter tasks={tasks} project="" selected={[]} onChange={vi.fn()} />);
    const trigger = screen.getByRole("button", { name: "More tags (2)" });
    await user.click(trigger);
    trigger.focus();
    expect(screen.getByRole("textbox", { name: "Search tags" })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("textbox", { name: "Search tags" })).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("closes and focuses the picked pill when no hidden tags remain", async () => {
    const user = userEvent.setup();
    const tasks = [task("T-1", { tags: Array.from({ length: 11 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    function Harness() {
      const [selected, setSelected] = useState<string[]>([]);
      return <TagFilter tasks={tasks} project="" selected={selected} onChange={setSelected} />;
    }
    render(<Harness />);
    await user.click(screen.getByRole("button", { name: "More tags (1)" }));
    await user.click(screen.getByRole("option", { name: "tag-10" }));
    expect(screen.queryByRole("textbox", { name: "Search tags" })).not.toBeInTheDocument();
    const picked = screen.getByRole("button", { name: "tag-10" });
    expect(picked).toHaveFocus();
    await user.click(picked);
    expect(screen.getByRole("button", { name: "More tags (1)" })).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Search tags" })).not.toBeInTheDocument();
  });

  it("keeps search focused after a nonfinal click or Enter and Escape returns focus to More tags", async () => {
    const user = userEvent.setup();
    const tasks = [task("T-1", { tags: Array.from({ length: 13 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    function Harness() {
      const [selected, setSelected] = useState<string[]>([]);
      return <TagFilter tasks={tasks} project="" selected={selected} onChange={setSelected} />;
    }
    render(<Harness />);
    const trigger = screen.getByRole("button", { name: "More tags (3)" });
    await user.click(trigger);
    await user.click(screen.getByRole("option", { name: "tag-10" }));
    const search = screen.getByRole("textbox", { name: "Search tags" });
    expect(search).toHaveFocus();
    await user.tab();
    await user.keyboard("{Enter}");
    expect(search).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("textbox", { name: "Search tags" })).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("keeps the popup inside a narrow viewport near the right and bottom edges", async () => {
    const user = userEvent.setup();
    const tasks = [task("T-1", { tags: Array.from({ length: 12 }, (_, i) => `tag-${String(i).padStart(2, "0")}`) })];
    render(<TagFilter tasks={tasks} project="" selected={[]} onChange={vi.fn()} />);
    const trigger = screen.getByRole("button", { name: "More tags (2)" });
    const initialWidth = window.innerWidth;
    const initialHeight = window.innerHeight;
    try {
    trigger.getBoundingClientRect = () => ({ x: 350, y: 700, top: 700, right: 390, bottom: 724, left: 350, width: 40, height: 24, toJSON: () => ({}) });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 844 });
    await user.click(trigger);
    const popup = screen.getByRole("listbox", { name: "More tags" }).parentElement;
    expect(popup).toHaveStyle({ position: "fixed", left: "118px" });
    expect(Number.parseFloat(popup?.style.top ?? "0")).toBeLessThan(700);
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: initialWidth });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: initialHeight });
    }
  });
});
