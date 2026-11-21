import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DateRangeControl } from "@/components/DateRangeControl";

describe("DateRangeControl", () => {
  it("offers the quick ranges and reports a changed selection", () => {
    const onChange = vi.fn();
    render(<DateRangeControl range="all" from="" to="" label="All time" onChange={onChange} />);
    expect(screen.getByRole("option", { name: "Today" })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "This week" })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "This month" })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "This year" })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "All time" })).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Time range"), { target: { value: "week" } });
    expect(onChange).toHaveBeenCalledWith("week");
  });

  it("shows custom dates and the selected range label", () => {
    const onChange = vi.fn();
    render(<DateRangeControl range="custom" from="2026-03-01" to="2026-03-08" label="Mar 1, 2026 – Mar 8, 2026" onChange={onChange} />);
    expect(screen.getByText("Mar 1, 2026 – Mar 8, 2026")).toBeInTheDocument();
    expect(screen.getByLabelText("From date")).toHaveValue("2026-03-01");
    expect(screen.getByLabelText("To date")).toHaveValue("2026-03-08");
    fireEvent.change(screen.getByLabelText("From date"), { target: { value: "2026-03-02" } });
    expect(onChange).toHaveBeenCalledWith("custom", "2026-03-02", "2026-03-08");
  });

  it("puts each label to the left of its field, in the same row, with the date label last", () => {
    const { container } = render(<DateRangeControl range="custom" from="2026-03-01" to="2026-03-08" label="Mar 1, 2026 – Mar 8, 2026" onChange={() => {}} />);
    const root = container.firstElementChild as HTMLElement;
    expect(Array.from(root.children).map((c) => c.tagName)).toEqual(["DIV", "DIV", "DIV", "SPAN"]);
    for (const group of Array.from(root.children).slice(0, 3)) {
      expect(group.children[0].tagName).toBe("LABEL");
      expect(group.className).toContain("items-center");
      expect(group.className).not.toContain("flex-col");
    }
    expect(root.className).toContain("items-center");
    expect(root.lastElementChild).toHaveTextContent("Mar 1, 2026 – Mar 8, 2026");
  });
});
