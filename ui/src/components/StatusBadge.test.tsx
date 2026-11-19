import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { STATUSES } from "@/lib/status";
import { StatusBadge } from "./StatusBadge";

describe("StatusBadge", () => {
  const cases: [string, string][] = [
    ["backlog", "Backlog"], ["todo", "To do"],
    ["blocked", "Blocked"],
    ["in_progress", "In progress"],
    ["stalled", "Stalled"],
    ["in_review", "In review"],
    ["reviewing", "Reviewing"],
    ["done", "Done"],
    ["cancelled", "Cancelled"],
  ];

  it("knows every status the API can return", () => {
    expect(STATUSES.map((s) => s.key)).toEqual(cases.map(([key]) => key));
  });

  it.each(cases)("shows %s as text with an icon, so colour is never the only signal", (status, label) => {
    const { container } = render(<StatusBadge status={status} />);
    const badge = screen.getByText(label);
    expect(badge).toBeInTheDocument();
    expect(badge.closest("[data-status]")).toHaveAttribute("data-status", status);
    expect(container.querySelector("svg")).not.toBeNull();
    expect(container.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
  });

  it("shows an unknown future status as a neutral badge with its raw text", () => {
    const { container } = render(<StatusBadge status="waiting_for_legal" />);
    const badge = screen.getByText("waiting_for_legal");
    expect(badge.closest("[data-status]")).toHaveAttribute("data-status", "waiting_for_legal");
    expect(badge.closest("[data-status]")?.className).toMatch(/status-todo/);
    expect(container.querySelector("svg")).not.toBeNull();
  });
});
