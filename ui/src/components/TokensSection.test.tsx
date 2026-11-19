import { act, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeEventSource } from "@/test/fakeEventSource";
import { TokensSection } from "./TokensSection";
import { renderWithApp } from "@/test/render";
import { tokenSum } from "@/test/fixtures";
import type { TokensData } from "@/lib/tokens";

beforeEach(() => {
  vi.stubGlobal("EventSource", FakeEventSource);
});
afterEach(() => {
  vi.unstubAllGlobals();
});

function tokens(over: Partial<TokensData> = {}): TokensData {
  return {
    totals: { work: tokenSum(1500), review: tokenSum(500), total: tokenSum(2000), completed: 2 },
    without_cost: 0,
    top: [
      { id: "T-9", title: "Big one", work: tokenSum(900), review: tokenSum(0), billable: 900 },
      { id: "T-4", title: "Small one", work: tokenSum(100), review: tokenSum(0), billable: 100 },
    ],
    series: [
      { date: "2026-11-18", work: tokenSum(1000), review: tokenSum(0), completed: 1, avg_billable_per_completed: 1000 },
      { date: "2026-11-19", work: tokenSum(500), review: tokenSum(500), completed: 0, avg_billable_per_completed: null },
    ],
    ...over,
  };
}

function section(data: TokensData, days = 7, onRange = vi.fn()) {
  renderWithApp(<TokensSection tokens={data} days={days} onRange={onRange} />);
  return { onRange };
}

describe("the Tokens section", () => {
  it("shows the totals, the top items as links, and the graph with a text alternative", () => {
    section(tokens());
    const dl = screen.getByText("Billable").closest("dl") as HTMLElement;
    expect(within(dl).getByText("2.0K")).toBeInTheDocument();
    const top = screen.getByRole("list").closest("ol") as HTMLElement;
    expect(within(top).getByRole("link", { name: "T-9" })).toHaveAttribute("href", "/task/T-9");
    expect(within(top).getByText("900")).toBeInTheDocument();
    const graph = screen.getByRole("img", { name: /^Tokens per day, work and review/ });
    expect(graph).toHaveAccessibleName(/2\.0K billable tokens over 7 days/);
  });

  it("the range buttons say which range is shown and call the handler with the chosen one", async () => {
    const { onRange } = section(tokens(), 7);
    expect(screen.getByRole("button", { name: "7 days" })).toHaveAttribute("aria-pressed", "true");
    await userEvent.click(screen.getByRole("button", { name: "30 days" }));
    expect(onRange).toHaveBeenCalledWith(30);
  });

  it("names the items without cost, and never draws an unknown average as 0", async () => {
    section(tokens({ without_cost: 2 }));
    expect(screen.getByText("2 items without cost (not counted)")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Show as table" }));
    const table = screen.getByRole("table");
    const row = within(table).getByText("Nov 19").closest("tr") as HTMLElement;
    expect(within(row).getByText("n/a")).toBeInTheDocument();
    expect(within(row).getAllByText("500")).toHaveLength(2); // work and review, each its own cell
  });

  it("a day shows its exact numbers on hover and on keyboard focus", async () => {
    section(tokens());
    const day = screen.getByRole("button", { name: /Nov 18: work 1\.0K, review 0, 1 completed, average 1\.0K per completed task/ });
    await userEvent.hover(day);
    expect(screen.getByText(/Nov 18: work 1\.0K/, { selector: "figcaption" })).toBeInTheDocument();
    await userEvent.unhover(day);
    act(() => day.focus());
    expect(screen.getByText(/Nov 18: work 1\.0K/, { selector: "figcaption" })).toBeInTheDocument();
  });

  it("the table view has the same days, one row each", async () => {
    section(tokens());
    await userEvent.click(screen.getByRole("button", { name: "Show as table" }));
    const rows = within(screen.getByRole("table")).getAllByRole("row");
    expect(rows).toHaveLength(3); // header and two days
    expect(screen.queryByRole("img", { name: "Tokens per day, work and review" })).not.toBeInTheDocument();
  });

  it("says so when there is no token count in the range", () => {
    section(tokens({ top: [], series: [] }));
    expect(screen.getByText("No token counts in this range.")).toBeInTheDocument();
  });
});
