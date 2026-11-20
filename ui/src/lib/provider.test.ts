import { describe, expect, it } from "vitest";
import { providerInfo, sessionProvider } from "@/lib/provider";

describe("providerInfo", () => {
  it("maps anthropic to Claude and openai to Codex", () => {
    expect(providerInfo("anthropic")).toEqual({ logo: "claude", label: "Claude" });
    expect(providerInfo("openai")).toEqual({ logo: "codex", label: "Codex" });
  });

  it("an unknown provider is the neutral mark with its own name", () => {
    expect(providerInfo("mistral")).toEqual({ logo: "neutral", label: "mistral" });
  });

  it("no provider is the neutral mark, labelled as such", () => {
    expect(providerInfo(null)).toEqual({ logo: "neutral", label: "No provider" });
    expect(providerInfo("  ")).toEqual({ logo: "neutral", label: "No provider" });
  });
});

describe("sessionProvider", () => {
  it("the account's provider wins, from either the dashboard field or the session field", () => {
    expect(sessionProvider({ account_provider: "openai", codex: false })).toBe("openai");
    expect(sessionProvider({ account: { provider: "anthropic" }, codex_thread: "t-1" })).toBe("anthropic");
  });

  it("a session with no account but a Codex thread is Codex", () => {
    expect(sessionProvider({ account: null, codex_thread: "t-1" })).toBe("openai");
    expect(sessionProvider({ account_provider: null, codex: true })).toBe("openai");
  });

  it("otherwise it is Claude", () => {
    expect(sessionProvider({ account: null, codex_thread: null })).toBe("anthropic");
    expect(sessionProvider({})).toBe("anthropic");
  });
});
