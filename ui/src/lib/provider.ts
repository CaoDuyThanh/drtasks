/**
 * The provider logo of an account or a session (T-104). Only this file knows the providers: their
 * names and labels come from the data, and a provider it does not know gets the neutral mark and its
 * own name.
 */

export type LogoName = "claude" | "codex" | "neutral" | "unknown";

export interface ProviderInfo {
  /** The provider mark; unknown is drawn inline, the others use `/provider-logos/<logo>.svg`. */
  logo: LogoName;
  /** The visible label: the provider's name. */
  label: string;
}

const KNOWN: Record<string, ProviderInfo> = {
  anthropic: { logo: "claude", label: "Claude" },
  openai: { logo: "codex", label: "Codex" },
};

/** The logo and label of a provider; a missing provider gets the unknown mark. */
export function providerInfo(provider: string | null | undefined): ProviderInfo {
  const name = provider?.trim() ?? "";
  if (name === "") return { logo: "unknown", label: "provider unknown" };
  return KNOWN[name] ?? { logo: "neutral", label: name };
}

/**
 * The provider of a session, using account, Codex thread, then a recognizable model name.
 * `codex` is the flag of the dashboard's agent rows, `codex_thread` the field of the session list.
 */
export function sessionProvider(s: {
  account_provider?: string | null;
  account?: { provider: string } | null;
  codex?: boolean;
  codex_thread?: string | null;
  model?: string | null;
}): string | null {
  const account = s.account_provider ?? s.account?.provider ?? null;
  if (account) return account;
  if (s.codex || s.codex_thread) return "openai";
  const model = s.model?.trim().toLowerCase() ?? "";
  if (model.startsWith("claude")) return "anthropic";
  if (model.startsWith("gpt") || model.startsWith("openai") || /^o\d/.test(model)) return "openai";
  return null;
}
