import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { SessionChip } from "./SessionChip";

describe("SessionChip", () => {
  it.each([
    ["listening", "Listening"],
    ["busy", "Busy"],
    ["idle", "Idle"],
    ["stalled", "Stalled"],
  ])("shows %s as text and an icon, so colour is not the only signal", (state, label) => {
    const { container } = render(<SessionChip state={state} />);
    const chip = screen.getByText(label).closest("[data-state]");
    expect(chip).toHaveAttribute("data-state", state);
    expect(container.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
  });

  it("shows a state it does not know as a neutral chip with its raw text", () => {
    const { container } = render(<SessionChip state="on_fire" />);
    expect(screen.getByText("on_fire").closest("[data-state]")?.className).toMatch(/status-todo/);
    expect(container.querySelector("svg")).not.toBeNull();
  });
});
