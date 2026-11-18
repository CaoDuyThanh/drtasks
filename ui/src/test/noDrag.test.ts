import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

describe("the board is read-only", () => {
  it("package.json has no drag-and-drop library", () => {
    const pkg = JSON.parse(readFileSync(resolve(process.cwd(), "package.json"), "utf8"));
    const names = Object.keys({ ...pkg.dependencies, ...pkg.devDependencies, ...pkg.optionalDependencies, ...pkg.peerDependencies });
    const drag = names.filter((n) => /dnd|drag|sortable|react-beautiful|pragmatic|muuri|gridstack/i.test(n));
    expect(drag).toEqual([]);
  });
});
