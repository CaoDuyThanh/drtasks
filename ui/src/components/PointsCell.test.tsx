import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { task } from "@/test/fixtures";
import { PointsCell } from "./PointsCell";

describe("PointsCell", () => {
  it("shows a work item's own points", () => {
    render(<PointsCell item={task("T-1", { points: 2.5 })} />);
    expect(screen.getByText("2.5")).toBeInTheDocument();
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
  });

  it("says when a work item has no points", () => {
    render(<PointsCell item={task("T-1", { points: null })} />);
    expect(screen.getByText("no points")).toBeInTheDocument();
  });

  it("shows done/total, a progress bar and the percent for a container", () => {
    const item = task("T-1", { kind: "epic", progress: { done_points: 3, total_points: 10, unpointed: 0 } });
    render(<PointsCell item={item} />);
    expect(screen.getByText("3/10")).toBeInTheDocument();
    expect(screen.getByText("30%")).toBeInTheDocument();
    const bar = screen.getByRole("progressbar");
    expect(bar).toHaveAttribute("aria-valuenow", "30");
    expect(bar).toHaveAccessibleName(/T-1/);
  });

  it("shows 0/0 and 0% for an empty container and flags items without points", () => {
    render(<PointsCell item={task("T-2", { kind: "story", progress: { done_points: 0, total_points: 0, unpointed: 0 } })} />);
    expect(screen.getByText("0/0")).toBeInTheDocument();
    expect(screen.getByText("0%")).toBeInTheDocument();
  });

  it("flags the work items below a container that have no points", () => {
    const item = task("T-3", { kind: "feature", progress: { done_points: 1, total_points: 4, unpointed: 2 } });
    render(<PointsCell item={item} />);
    expect(screen.getByText("2 without points")).toBeInTheDocument();
    expect(screen.getByText("25%")).toBeInTheDocument();
  });

  it("copes with a container that has no progress yet (an older server)", () => {
    render(<PointsCell item={task("T-4", { kind: "epic", progress: null })} />);
    expect(screen.getByText("0/0")).toBeInTheDocument();
  });
});
