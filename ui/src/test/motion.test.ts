import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const css = readFileSync(resolve(process.cwd(), "src/index.css"), "utf8");

describe("reduced motion", () => {
  const start = css.indexOf("@media (prefers-reduced-motion: reduce)");
  const block = start < 0 ? "" : css.slice(start, css.indexOf("\n  }\n", start) + 5);

  it("is respected: the stylesheet switches animations, transitions and smooth scrolling off", () => {
    expect(start).toBeGreaterThan(-1);
    expect(block).toMatch(/animation-duration:\s*0\.01ms\s*!important/);
    expect(block).toMatch(/animation-iteration-count:\s*1\s*!important/);
    expect(block).toMatch(/transition-duration:\s*0\.01ms\s*!important/);
    expect(block).toMatch(/scroll-behavior:\s*auto\s*!important/);
  });
});
