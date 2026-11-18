import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RelativeTime } from "./RelativeTime";

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
});
afterEach(() => vi.useRealTimers());

describe("RelativeTime", () => {
  it("shows the time since an instant, with the exact time as the tooltip and in the datetime", () => {
    render(<RelativeTime iso="2026-11-17T11:55:00.000Z" />);
    const el = screen.getByText("5 minutes ago");
    expect(el.tagName).toBe("TIME");
    expect(el).toHaveAttribute("datetime", "2026-11-17T11:55:00.000Z");
    expect(el.getAttribute("title")).toMatch(/2026-11-17 \d\d:\d\d:\d\d/);
  });

  it("keeps counting without a reload", () => {
    render(<RelativeTime iso="2026-11-17T11:59:50.000Z" />);
    expect(screen.getByText("just now")).toBeInTheDocument();
    act(() => void vi.advanceTimersByTime(60_000));
    expect(screen.getByText("1 minute ago")).toBeInTheDocument();
    act(() => void vi.advanceTimersByTime(10 * 60_000));
    expect(screen.getByText("11 minutes ago")).toBeInTheDocument();
    act(() => void vi.advanceTimersByTime(2 * 3600_000));
    expect(screen.getByText("2 hours ago")).toBeInTheDocument();
  });

  it("stops its timer when it goes away", () => {
    const { unmount } = render(<RelativeTime iso="2026-11-17T11:59:50.000Z" />);
    unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("shows the raw text of a time it cannot read", () => {
    render(<RelativeTime iso="yesterday-ish" />);
    expect(screen.getByText("yesterday-ish")).toBeInTheDocument();
  });
});
