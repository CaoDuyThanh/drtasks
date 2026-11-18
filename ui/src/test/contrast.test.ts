// WCAG AA for the colours the UI uses for text: 4.5:1 for normal text. The colours are the CSS
// variables of src/index.css, read from the file, so a re-theme that breaks contrast fails here.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const css = readFileSync(resolve(process.cwd(), "src/index.css"), "utf8");

type Vars = Record<string, string>;

function varsOf(block: string): Vars {
  const vars: Vars = {};
  for (const m of block.matchAll(/--([a-z-]+):\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
  return vars;
}

/** The body of the first `{ ... }` after `selector` in the CSS. */
function blockAfter(selector: string): string {
  const start = css.indexOf(selector);
  if (start < 0) throw new Error(`no ${selector} in index.css`);
  const open = css.indexOf("{", start);
  let depth = 0;
  for (let i = open; i < css.length; i++) {
    if (css[i] === "{") depth++;
    if (css[i] === "}" && --depth === 0) return css.slice(open + 1, i);
  }
  throw new Error("unbalanced braces");
}

const light = varsOf(blockAfter(":root {"));
const darkByMedia = varsOf(blockAfter(":root:not([data-theme=\"light\"]) {"));
const darkByChoice = varsOf(blockAfter(":root[data-theme=\"dark\"] {"));

function hsl(triplet: string): [number, number, number] {
  const [h, s, l] = triplet.split(/\s+/).map((x) => parseFloat(x));
  const a = (s / 100) * Math.min(l / 100, 1 - l / 100);
  const f = (n: number) => {
    const k = (n + h / 30) % 12;
    return l / 100 - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
  };
  return [f(0), f(8), f(4)];
}

function luminance([r, g, b]: [number, number, number]): number {
  const c = (v: number) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  return 0.2126 * c(r) + 0.7152 * c(g) + 0.0722 * c(b);
}

function ratio(a: [number, number, number], b: [number, number, number]): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

/** `fg` at `alpha` over `bg`. */
function over(fg: [number, number, number], alpha: number, bg: [number, number, number]): [number, number, number] {
  return [0, 1, 2].map((i) => fg[i] * alpha + bg[i] * (1 - alpha)) as [number, number, number];
}

const GROUPS = ["todo", "blocked", "active", "review", "stalled", "done", "cancelled"];

describe.each([
  ["light", light],
  ["dark", { ...light, ...darkByMedia }],
])("contrast in the %s theme", (_name, v) => {
  const page = hsl(v["background"]);
  const card = hsl(v["card"]);

  it.each(GROUPS)("status colour %s is readable on its tinted badge (page and card)", (g) => {
    const fg = hsl(v[`status-${g}`]);
    for (const surface of [page, card]) {
      const badgeBg = over(fg, 0.1, surface); // the badge is bg-status-x/10
      expect(ratio(fg, badgeBg), `status-${g}`).toBeGreaterThanOrEqual(4.5);
      expect(ratio(fg, surface), `status-${g} on the plain surface`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("body, secondary and error text are readable on the page, the cards and the muted fills", () => {
    const pairs: [string, string][] = [
      ["foreground", "background"],
      ["card-foreground", "card"],
      ["muted-foreground", "background"],
      ["muted-foreground", "card"],
      ["muted-foreground", "muted"],
      ["secondary-foreground", "secondary"],
      ["primary-foreground", "primary"],
      ["destructive", "background"],
      ["destructive", "card"],
    ];
    for (const [fg, bg] of pairs) {
      expect(ratio(hsl(v[fg]), hsl(v[bg])), `${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("the focus ring is visible against the page (3:1 for UI components)", () => {
    expect(ratio(hsl(v["ring"]), page)).toBeGreaterThanOrEqual(3);
    expect(ratio(hsl(v["ring"]), card)).toBeGreaterThanOrEqual(3);
  });
});

describe("the two ways to get the dark theme", () => {
  it("(system setting and the manual toggle) define exactly the same variables", () => {
    expect(darkByChoice).toEqual(darkByMedia);
    expect(Object.keys(darkByMedia).length).toBeGreaterThan(10);
  });
});
