import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { MultiSelectDropdown } from "./MultiSelectDropdown";

const options = [
  { value: "dev", label: "dev" },
  { value: "reviewer", label: "reviewer" },
];

describe("MultiSelectDropdown", () => {
  it("opens as a listbox and keeps it open while toggling several rows", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    const { rerender } = render(
      <MultiSelectDropdown id="role-filter" label="Role" options={options} selected={[]} onChange={onChange} />,
    );

    const trigger = screen.getByRole("combobox", { name: "Role" });
    expect(trigger.tagName).toBe("SELECT");
    expect(trigger).toHaveClass("h-8", "border-input", "pr-8", "py-0", "text-sm");
    expect(trigger).toHaveTextContent("All");
    await user.click(trigger);
    const list = screen.getByRole("listbox", { name: "Role" });
    expect(list).toHaveClass("bg-card", "text-card-foreground");
    await user.click(within(list).getByRole("option", { name: "dev" }));
    expect(onChange).toHaveBeenLastCalledWith(["dev"]);
    expect(screen.getByRole("listbox", { name: "Role" })).toBeInTheDocument();

    rerender(
      <MultiSelectDropdown id="role-filter" label="Role" options={options} selected={["dev"]} onChange={onChange} />,
    );
    expect(screen.getByRole("combobox", { name: "Role" })).toHaveTextContent("dev");
    expect(within(screen.getByRole("listbox", { name: "Role" })).getByRole("option", { name: "dev" })).toHaveAttribute("aria-selected", "true");
    await user.click(within(screen.getByRole("listbox", { name: "Role" })).getByRole("option", { name: "reviewer" }));
    expect(onChange).toHaveBeenLastCalledWith(["dev", "reviewer"]);
    rerender(
      <MultiSelectDropdown id="role-filter" label="Role" options={options} selected={["dev", "reviewer"]} onChange={onChange} />,
    );
    expect(screen.getByRole("combobox", { name: "Role" })).toHaveTextContent("2 selected");
  });

  it("supports keyboard opening, movement, toggling, and Escape", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    render(<MultiSelectDropdown id="role-filter" label="Role" options={options} selected={[]} onChange={onChange} />);
    const trigger = screen.getByRole("combobox", { name: "Role" });

    trigger.focus();
    await user.keyboard("{Enter}{ArrowDown} ");
    expect(onChange).toHaveBeenLastCalledWith(["reviewer"]);
    expect(screen.getByRole("listbox", { name: "Role" })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("listbox", { name: "Role" })).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("closes when clicking outside and hides a filter with no options", async () => {
    const user = userEvent.setup();
    const { rerender } = render(
      <>
        <MultiSelectDropdown id="role-filter" label="Role" options={options} selected={[]} onChange={vi.fn()} />
        <button type="button">Outside</button>
      </>,
    );
    await user.click(screen.getByRole("combobox", { name: "Role" }));
    fireEvent.pointerDown(screen.getByRole("button", { name: "Outside" }));
    expect(screen.queryByRole("listbox", { name: "Role" })).not.toBeInTheDocument();

    rerender(<MultiSelectDropdown id="account-filter" label="Account" options={[]} selected={[]} onChange={vi.fn()} />);
    expect(screen.queryByText("Account")).not.toBeInTheDocument();
  });
});
