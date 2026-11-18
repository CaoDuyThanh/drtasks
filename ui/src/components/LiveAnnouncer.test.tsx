import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LiveProvider } from "@/lib/live";
import { FakeEventSource } from "@/test/fakeEventSource";
import { LiveAnnouncer } from "./LiveAnnouncer";

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  render(
    <QueryClientProvider client={new QueryClient()}>
      <LiveProvider>
        <LiveAnnouncer />
      </LiveProvider>
    </QueryClientProvider>,
  );
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const message = () => screen.getByTestId("announcer").textContent;
const change = () => act(() => FakeEventSource.last.emit("change", "1"));
const advance = (ms: number) => act(() => void vi.advanceTimersByTime(ms));

describe("LiveAnnouncer", () => {
  it("is a polite live region that is silent at first", () => {
    const region = screen.getByTestId("announcer");
    expect(region).toHaveAttribute("role", "status");
    expect(region).toHaveAttribute("aria-live", "polite");
    expect(message()).toBe("");
  });

  it("says 'Data updated' when the data changed, and clears it again", () => {
    change();
    expect(message()).toBe("Data updated");
    advance(3000);
    expect(message()).toBe("");
  });

  it("does not announce a second change within 10 seconds, however many there are", () => {
    change();
    advance(3000);
    for (let i = 0; i < 5; i++) {
      advance(1000);
      change();
    }
    expect(message()).toBe("");
  });

  it("announces again once 10 seconds have passed since the last announcement", () => {
    change();
    advance(9_999);
    change();
    expect(message()).toBe("");
    advance(2);
    change();
    expect(message()).toBe("Data updated");
  });

  it("does not announce the hello of a (re)connection", () => {
    act(() => FakeEventSource.last.emit("hello", "0"));
    expect(message()).toBe("");
  });
});
