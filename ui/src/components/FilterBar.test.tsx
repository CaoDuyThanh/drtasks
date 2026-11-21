import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { EMPTY_FILTERS, type Filters } from "@/lib/filters";
import { task } from "@/test/fixtures";
import { FilterBar } from "./FilterBar";

describe("FilterBar", () => {
  it("omits Project and uses the shared dropdowns for Status, Kind, Role and Agent", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    const tasks = [
      task("T-1", { status: "todo", agent: "dev-1", assignee_role: "dev" }),
      task("T-2", { kind: "bug", status: "done", agent: "dev-2", assignee_role: "reviewer" }),
    ];
    const filters: Filters = { ...EMPTY_FILTERS, role: ["dev"] };
    render(<FilterBar tasks={tasks} filters={filters} onChange={onChange} />);

    expect(screen.queryByText("Project")).not.toBeInTheDocument();
    for (const label of ["Status", "Kind", "Agent"]) {
      expect(screen.getByRole("combobox", { name: label })).toHaveTextContent("All");
    }
    expect(screen.getByRole("combobox", { name: "Role" })).toHaveTextContent("dev");

    await user.click(screen.getByRole("combobox", { name: "Role" }));
    const roles = screen.getByRole("listbox", { name: "Role" });
    await user.click(within(roles).getByRole("option", { name: "reviewer" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...filters, role: ["dev", "reviewer"] }, false);
    expect(screen.getByRole("listbox", { name: "Role" })).toBeInTheDocument();
  });

  it("shows selected values and Clear filters clears every filter", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    const filters: Filters = { ...EMPTY_FILTERS, status: ["todo", "done"], project: "drtasks", tags: ["ui"] };
    render(<FilterBar tasks={[task("T-1", { tags: ["ui"] })]} filters={filters} onChange={onChange} />);

    expect(screen.getByRole("combobox", { name: "Status" })).toHaveTextContent("2 selected");
    await user.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(onChange).toHaveBeenCalledWith(EMPTY_FILTERS);
  });
});
