import { QueryClient, QueryClientProvider, useQuery } from "@tanstack/react-query";
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ConnectionBanner } from "@/components/ConnectionBanner";
import { FakeEventSource } from "@/test/fakeEventSource";
import { backoffDelay, LiveProvider, useConnectionInfo } from "./live";

let version = 0;
const fetcher = vi.fn(async () => ++version);
let visibility = "visible";

function Probe() {
  const { state, attempt } = useConnectionInfo();
  const { data } = useQuery({ queryKey: ["probe"], queryFn: fetcher });
  return (
    <p data-testid="probe">
      {`${state} #${attempt} / data ${String(data)}`}
    </p>
  );
}

function setup() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: 600_000, gcTime: Infinity } } });
  return render(
    <QueryClientProvider client={client}>
      <LiveProvider>
        <Probe />
        <ConnectionBanner />
      </LiveProvider>
    </QueryClientProvider>,
  );
}

const flush = () => act(async () => void (await vi.advanceTimersByTimeAsync(0)));
const advance = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const probe = () => screen.getByTestId("probe").textContent;
const banner = () => screen.queryByTestId("connection-banner");
const connections = () => FakeEventSource.instances.length;
const hello = (source = FakeEventSource.last) =>
  act(() => {
    source.open();
    source.emit("hello", "0");
  });
const setVisibility = (state: "visible" | "hidden") => {
  visibility = state;
  act(() => void document.dispatchEvent(new Event("visibilitychange")));
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-11-17T12:00:00.000Z"));
  version = 0;
  visibility = "visible";
  fetcher.mockClear();
  FakeEventSource.reset();
  vi.stubGlobal("EventSource", FakeEventSource);
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => visibility });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("backoffDelay", () => {
  it("doubles from one second up to thirty seconds", () => {
    expect([0, 1, 2, 3, 4, 5, 6, 20].map(backoffDelay)).toEqual([1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]);
  });
});

describe("LiveProvider", () => {
  it("opens one stream to /ui/events and reports the connection state", async () => {
    setup();
    await flush();
    expect(probe()).toBe("connecting #0 / data 1");
    expect(connections()).toBe(1);
    expect(FakeEventSource.last.url).toBe("/ui/events");
    hello();
    expect(probe()).toBe("live #0 / data 1");
    expect(banner()).toBeNull();
  });

  it("refetches the queries on a change event, but not on the first hello", async () => {
    setup();
    await flush();
    hello();
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(1);
    act(() => FakeEventSource.last.emit("change", "1"));
    await flush();
    expect(probe()).toBe("live #0 / data 2");
  });

  it("closes the stream and stops its timers when it goes away", async () => {
    const { unmount } = setup();
    await flush();
    FakeEventSource.last.drop();
    unmount();
    expect(FakeEventSource.instances.every((s) => s.closed)).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("reconnecting", () => {
  it("shows a banner when the stream breaks and tries again after a second, not before", async () => {
    setup();
    await flush();
    hello();
    act(() => FakeEventSource.last.drop());
    expect(probe()).toBe("reconnecting #1 / data 1");
    expect(banner()).toHaveTextContent(/Disconnected.*retrying/i);
    expect(FakeEventSource.instances[0].closed).toBe(true);
    await advance(999);
    expect(connections()).toBe(1);
    await advance(1);
    expect(connections()).toBe(2);
    expect(FakeEventSource.last.url).toBe("/ui/events");
  });

  it("waits longer after every failed attempt: 1 s, 2 s, 4 s, 8 s", async () => {
    setup();
    await flush();
    for (const wait of [1000, 2000, 4000, 8000]) {
      const before = connections();
      act(() => FakeEventSource.last.drop());
      await advance(wait - 1);
      expect(connections(), `before ${wait} ms`).toBe(before);
      await advance(1);
      expect(connections(), `after ${wait} ms`).toBe(before + 1);
    }
    expect(probe()).toContain("reconnecting #4");
    expect(banner()).toHaveTextContent(/attempt 4/i);
  });

  it("never waits more than thirty seconds", async () => {
    setup();
    await flush();
    for (let i = 0; i < 8; i++) {
      act(() => FakeEventSource.last.drop());
      await advance(30_000);
    }
    const before = connections();
    act(() => FakeEventSource.last.drop());
    await advance(29_999);
    expect(connections()).toBe(before);
    await advance(1);
    expect(connections()).toBe(before + 1);
  });

  it("hides the banner, refetches everything and starts over with one second once the server answers again", async () => {
    setup();
    await flush();
    hello();
    act(() => FakeEventSource.last.drop());
    await advance(1000);
    expect(banner()).not.toBeNull();
    hello();
    await flush();
    expect(banner()).toBeNull();
    expect(probe()).toBe("live #0 / data 2"); // refetched: a change may have been missed
    // the backoff was reset
    act(() => FakeEventSource.last.drop());
    const before = connections();
    await advance(1000);
    expect(connections()).toBe(before + 1);
  });

  it("shows the banner when the very first connection fails", async () => {
    setup();
    await flush();
    act(() => FakeEventSource.last.drop());
    expect(banner()).not.toBeNull();
  });
});

describe("a tab that comes back", () => {
  it("refetches when it becomes visible after more than 30 seconds", async () => {
    setup();
    await flush();
    hello();
    setVisibility("hidden");
    await advance(31_000);
    setVisibility("visible");
    await flush();
    expect(probe()).toBe("live #0 / data 2");
  });

  it("does not refetch when it was hidden for 30 seconds or less", async () => {
    setup();
    await flush();
    hello();
    setVisibility("hidden");
    await advance(30_000);
    setVisibility("visible");
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(1);
  });

  it("does not refetch because it became hidden", async () => {
    setup();
    await flush();
    hello();
    setVisibility("hidden");
    await advance(120_000);
    await flush();
    expect(fetcher).toHaveBeenCalledTimes(1);
  });

  it("reconnects at once, without waiting for the backoff, when it is visible again while disconnected", async () => {
    setup();
    await flush();
    act(() => FakeEventSource.last.drop());
    await advance(1000);
    act(() => FakeEventSource.last.drop()); // second failure: the next wait is 2 s
    const before = connections();
    setVisibility("hidden");
    setVisibility("visible");
    expect(connections()).toBe(before + 1);
  });

  it("reconnects at once when the browser comes back online", async () => {
    setup();
    await flush();
    act(() => FakeEventSource.last.drop());
    const before = connections();
    act(() => void window.dispatchEvent(new Event("online")));
    expect(connections()).toBe(before + 1);
  });
});
