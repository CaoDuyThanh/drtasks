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

  it("no provider is labelled unknown", () => {
    expect(providerInfo(null)).toEqual({ logo: "unknown", label: "provider unknown" });
    expect(providerInfo("  ")).toEqual({ logo: "unknown", label: "provider unknown" });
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

  it("uses the model when the account and thread do not identify the provider", () => {
    expect(sessionProvider({ model: "gpt-6.1-terra" })).toBe("openai");
    expect(sessionProvider({ model: "claude-3-7-sonnet" })).toBe("anthropic");
    expect(sessionProvider({ model: "o3-mini" })).toBe("openai");
  });

  it("uses account before thread and thread before model", () => {
    expect(sessionProvider({ account_provider: "anthropic", codex_thread: "t-1", model: "gpt-6.1-terra" })).toBe("anthropic");
    expect(sessionProvider({ codex_thread: "t-1", model: "claude-3-7-sonnet" })).toBe("openai");
  });

  it("returns no provider when nothing identifies the session", () => {
    expect(sessionProvider({ account: null, codex_thread: null })).toBeNull();
    expect(sessionProvider({})).toBeNull();
  });
});
