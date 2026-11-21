import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { session } from "@/test/fixtures";
import { EMPTY_SESSION_FILTERS } from "@/lib/sessionFilters";
import { SessionFilterBar } from "./SessionFilterBar";

const sessions = [
  session("dev-1", { display_name: "Backend dev", state: "listening", project: "drtasks", role: "dev", model: "gpt-6.1-terra", account: { label: "work", provider: "openai" } }),
  session("rev-1", { state: "busy", project: "website", role: "reviewer", model: "claude-sonnet", account: { label: "home", provider: "anthropic" } }),
];

describe("SessionFilterBar", () => {
  it("omits Project and renders the multi-choice dropdowns with repeated-selection changes", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    const { rerender } = render(<SessionFilterBar sessions={sessions} filters={EMPTY_SESSION_FILTERS} onChange={onChange} onClear={vi.fn()} />);
    expect(screen.getByRole("search", { name: "Filter sessions" })).toBeInTheDocument();
    expect(screen.getByLabelText("Search")).toHaveAttribute("placeholder", "Search names and models");
    expect(screen.queryByLabelText("Project")).not.toBeInTheDocument();
    const role = screen.getByRole("combobox", { name: "Role" });
    expect(role).toHaveTextContent("All");
    expect(screen.getByRole("combobox", { name: "State" })).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Provider" })).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Account" })).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Search"), { target: { value: "backend" } });
    expect(onChange).toHaveBeenCalledWith({ ...EMPTY_SESSION_FILTERS, q: "backend" }, true);
    await user.click(role);
    const roleList = screen.getByRole("listbox", { name: "Role" });
    expect(within(roleList).getByRole("option", { name: "reviewer" })).toHaveAttribute("aria-selected", "false");
    await user.click(within(roleList).getByRole("option", { name: "dev" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...EMPTY_SESSION_FILTERS, role: ["dev"] }, false);
    expect(screen.getByRole("listbox", { name: "Role" })).toBeInTheDocument();
    rerender(<SessionFilterBar sessions={sessions} filters={{ ...EMPTY_SESSION_FILTERS, role: ["dev"] }} onChange={onChange} onClear={vi.fn()} />);
    await user.click(within(screen.getByRole("listbox", { name: "Role" })).getByRole("option", { name: "reviewer" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...EMPTY_SESSION_FILTERS, role: ["dev", "reviewer"] }, false);
    rerender(<SessionFilterBar sessions={sessions} filters={{ ...EMPTY_SESSION_FILTERS, role: ["dev", "reviewer"] }} onChange={onChange} onClear={vi.fn()} />);
    expect(screen.getByRole("combobox", { name: "Role" })).toHaveTextContent("2 selected");
  });

  it("shows Clear filters only when a filter is active", () => {
    const onClear = vi.fn();
    const { rerender } = render(<SessionFilterBar sessions={sessions} filters={EMPTY_SESSION_FILTERS} onChange={vi.fn()} onClear={onClear} />);
    expect(screen.queryByRole("button", { name: "Clear filters" })).not.toBeInTheDocument();
    rerender(<SessionFilterBar sessions={sessions} filters={{ ...EMPTY_SESSION_FILTERS, project: "drtasks" }} onChange={vi.fn()} onClear={onClear} />);
    expect(screen.queryByRole("button", { name: "Clear filters" })).not.toBeInTheDocument();
    rerender(<SessionFilterBar sessions={sessions} filters={{ ...EMPTY_SESSION_FILTERS, state: ["busy"] }} onChange={vi.fn()} onClear={onClear} />);
    screen.getByRole("button", { name: "Clear filters" }).click();
    expect(onClear).toHaveBeenCalledOnce();
  });

  it("hides the Account field when no session has account data", () => {
    render(<SessionFilterBar sessions={[session("dev-1", { account: null })]} filters={EMPTY_SESSION_FILTERS} onChange={vi.fn()} onClear={vi.fn()} />);
    expect(screen.queryByLabelText("Account")).not.toBeInTheDocument();
  });
});
