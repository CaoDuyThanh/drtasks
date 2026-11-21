import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { session } from "@/test/fixtures";
import { EMPTY_SESSION_FILTERS } from "@/lib/sessionFilters";
import { SessionFilterBar } from "./SessionFilterBar";

const sessions = [
  session("dev-1", { display_name: "Backend dev", state: "listening", project: "drtasks", role: "dev", model: "gpt-6.1-terra", account: { label: "work", provider: "openai" } }),
  session("rev-1", { state: "busy", project: "website", role: "reviewer", model: "claude-sonnet", account: { label: "home", provider: "anthropic" } }),
];

describe("SessionFilterBar", () => {
  it("shows filters supported by session data and writes changes", () => {
    const onChange = vi.fn();
    render(<SessionFilterBar sessions={sessions} filters={EMPTY_SESSION_FILTERS} onChange={onChange} onClear={vi.fn()} />);
    expect(screen.getByRole("search", { name: "Filter sessions" })).toBeInTheDocument();
    expect(screen.getByLabelText("Search")).toHaveAttribute("placeholder", "Search names and models");
    expect(screen.getByLabelText("Project")).toHaveTextContent("drtasks");
    expect(screen.getByLabelText("Role")).toHaveTextContent("reviewer");
    expect(screen.getByLabelText("State")).toHaveTextContent("limited");
    expect(screen.getByLabelText("Provider")).toHaveTextContent("Claude");
    expect(screen.getByLabelText("Account")).toHaveTextContent("work");
    fireEvent.change(screen.getByLabelText("Search"), { target: { value: "backend" } });
    expect(onChange).toHaveBeenCalledWith({ ...EMPTY_SESSION_FILTERS, q: "backend" }, true);
  });

  it("shows Clear filters only when a filter is active", () => {
    const onClear = vi.fn();
    const { rerender } = render(<SessionFilterBar sessions={sessions} filters={EMPTY_SESSION_FILTERS} onChange={vi.fn()} onClear={onClear} />);
    expect(screen.queryByRole("button", { name: "Clear filters" })).not.toBeInTheDocument();
    rerender(<SessionFilterBar sessions={sessions} filters={{ ...EMPTY_SESSION_FILTERS, state: "busy" }} onChange={vi.fn()} onClear={onClear} />);
    screen.getByRole("button", { name: "Clear filters" }).click();
    expect(onClear).toHaveBeenCalledOnce();
  });
});
