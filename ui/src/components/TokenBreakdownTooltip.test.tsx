import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TokenBreakdownTooltip } from "@/components/TokenBreakdownTooltip";
import type { ProviderTokenTotal } from "@/lib/providerTokens";

const breakdown: ProviderTokenTotal[] = [
  { provider: "anthropic", total: 23_000, partial: false, accounts: null },
  { provider: "openai", total: null, partial: true, accounts: null },
];

function renderTooltip() {
  render(
    <TokenBreakdownTooltip breakdown={breakdown} accessibleName="Tokens 23K">
      <span>23K</span>
    </TokenBreakdownTooltip>,
  );
  return screen.getByRole("button", { name: "Tokens 23K" });
}

describe("TokenBreakdownTooltip", () => {
  afterEach(() => vi.restoreAllMocks());

  it("opens on hover and closes when the pointer leaves", async () => {
    const user = userEvent.setup();
    const trigger = renderTooltip();

    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    await user.hover(trigger);
    const tooltip = screen.getByRole("tooltip");
    expect(tooltip).toHaveTextContent("Claude");
    expect(tooltip).toHaveTextContent("23.0K");
    expect(tooltip).toHaveTextContent("Codex");
    expect(tooltip).toHaveTextContent("n/a");
    await user.unhover(trigger);
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
  });

  it("opens on keyboard focus and closes on Escape", async () => {
    const user = userEvent.setup();
    const trigger = renderTooltip();

    await user.tab();
    expect(trigger).toHaveFocus();
    const tooltip = screen.getByRole("tooltip");
    expect(trigger).toHaveAttribute("aria-describedby", tooltip.id);
    expect(tooltip).toHaveTextContent("Tokens by provider");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
  });

  it("opens when tapped on a touch screen", () => {
    const trigger = renderTooltip();

    fireEvent.pointerDown(trigger, { pointerType: "touch" });
    fireEvent.click(trigger);

    expect(screen.getByRole("tooltip")).toHaveTextContent("Codex");
  });

  it("shows account totals only when the provider has multiple accounts", async () => {
    const user = userEvent.setup();
    render(
      <TokenBreakdownTooltip
        breakdown={[
          {
            provider: "anthropic",
            total: 6_000,
            partial: false,
            accounts: [
              { label: "personal", total: 4_000, partial: false },
              { label: "work", total: 2_000, partial: false },
            ],
          },
        ]}
        accessibleName="Tokens 6K"
      >
        6K
      </TokenBreakdownTooltip>,
    );
    await user.hover(screen.getByRole("button", { name: "Tokens 6K" }));

    expect(screen.getByRole("tooltip")).toHaveTextContent("personal");
    expect(screen.getByRole("tooltip")).toHaveTextContent("work");
  });

  it("keeps the popup inside the visible page width beside a scrollbar", async () => {
    Object.defineProperty(document.documentElement, "clientWidth", { configurable: true, value: 600 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 700 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.getAttribute("aria-label") === "Tokens 23K") {
        return { x: 580, y: 100, left: 580, right: 600, top: 100, bottom: 120, width: 20, height: 20, toJSON: () => ({}) } as DOMRect;
      }
      if (this.getAttribute("role") === "tooltip") {
        return { x: 0, y: 0, left: 0, right: 256, top: 0, bottom: 64, width: 256, height: 64, toJSON: () => ({}) } as DOMRect;
      }
      return { x: 0, y: 0, left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0, toJSON: () => ({}) } as DOMRect;
    });
    const user = userEvent.setup();
    const trigger = renderTooltip();
    await user.hover(trigger);

    expect(screen.getByRole("tooltip")).toHaveStyle({ left: "336px" });
  });
});
