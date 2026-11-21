import { render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeEventSource } from "@/test/fakeEventSource";
import { AccountsStrip } from "./AccountsStrip";
import { ProviderLogo } from "./ProviderLogo";
import { SessionCard } from "./SessionCard";
import { session } from "@/test/fixtures";
import { renderWithApp } from "@/test/render";
import type { Account, Task } from "@/lib/api";

const noTasks = new Map<string, Task>();

beforeEach(() => {
  vi.stubGlobal("EventSource", FakeEventSource);
});
afterEach(() => {
  vi.unstubAllGlobals();
});

function account(label: string, provider: string): Account {
  return { label, provider, sessions: 1, warn_percent: 80, windows: [] };
}

describe("ProviderLogo", () => {
  it("shows the provider name as visible text next to its logo", () => {
    render(<ProviderLogo provider="anthropic" />);
    const logo = screen.getByTestId("provider-logo");
    expect(logo).toHaveAttribute("data-logo", "claude");
    expect(within(logo).getByText("Claude")).toBeVisible();
    expect(logo.querySelector("img")).toHaveAttribute("src", "/provider-logos/claude.svg");
  });

  it("an unknown provider is the neutral mark and is named as it is", () => {
    render(<ProviderLogo provider="mistral" />);
    const logo = screen.getByTestId("provider-logo");
    expect(logo).toHaveAttribute("data-logo", "neutral");
    expect(within(logo).getByText("mistral")).toBeInTheDocument();
  });

  it("shows an accessible question mark when the provider is unknown", () => {
    render(<ProviderLogo provider={null} />);
    const logo = screen.getByTestId("provider-logo");
    expect(logo).toHaveAttribute("data-logo", "unknown");
    expect(within(logo).getByText("provider unknown")).toBeVisible();
    expect(within(logo).getByRole("img", { name: "provider unknown" }).tagName.toLowerCase()).toBe("svg");
  });
});

describe("AccountsStrip", () => {
  it("shows the logo of each account's provider", () => {
    renderWithApp(<AccountsStrip accounts={[account("home", "anthropic"), account("work", "openai")]} unaccounted={0} />);
    expect(within(screen.getByTestId("account-home")).getByTestId("provider-logo")).toHaveAttribute("data-logo", "claude");
    expect(within(screen.getByTestId("account-work")).getByTestId("provider-logo")).toHaveAttribute("data-logo", "codex");
  });
});

describe("SessionCard", () => {
  it("a session with an account shows the logo of the account's provider", () => {
    renderWithApp(
      <SessionCard session={session("dev-1", { account: { label: "work", provider: "openai" } })} tasksById={noTasks} heldSince={{}} pings={{}} />,
    );
    expect(within(screen.getByTestId("session-dev-1")).getByTestId("provider-logo")).toHaveAttribute("data-logo", "codex");
  });

  it("a session with no account but a Codex thread shows the Codex logo", () => {
    renderWithApp(
      <SessionCard session={session("dev-2", { codex_thread: "thread-1" })} tasksById={noTasks} heldSince={{}} pings={{}} />,
    );
    expect(within(screen.getByTestId("session-dev-2")).getByTestId("provider-logo")).toHaveAttribute("data-logo", "codex");
  });

  it("a session with neither shows the unknown mark", () => {
    renderWithApp(<SessionCard session={session("dev-3")} tasksById={noTasks} heldSince={{}} pings={{}} />);
    expect(within(screen.getByTestId("session-dev-3")).getByTestId("provider-logo")).toHaveAttribute("data-logo", "unknown");
  });

  it("uses a recognized model when no account or thread identifies a session", () => {
    renderWithApp(<SessionCard session={session("dev-5", { model: "gpt-6.1-terra" })} tasksById={noTasks} heldSince={{}} pings={{}} />);
    expect(within(screen.getByTestId("session-dev-5")).getByTestId("provider-logo")).toHaveAttribute("data-logo", "codex");
  });

  it("an unknown account provider shows the neutral mark with the provider's name", () => {
    renderWithApp(
      <SessionCard session={session("dev-4", { account: { label: "x", provider: "mistral" } })} tasksById={noTasks} heldSince={{}} pings={{}} />,
    );
    const logo = within(screen.getByTestId("session-dev-4")).getByTestId("provider-logo");
    expect(logo).toHaveAttribute("data-logo", "neutral");
    expect(within(logo).getByText("mistral")).toBeInTheDocument();
  });
});
