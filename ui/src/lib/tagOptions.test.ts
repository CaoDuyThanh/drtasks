import { describe, expect, it } from "vitest";
import { task } from "@/test/fixtures";
import { chooseTagShortlist } from "./tagOptions";

describe("chooseTagShortlist", () => {
  it("keeps the six most-used tags and the four newest tags from the rest", () => {
    const tasks = [
      ...Array.from({ length: 6 }, (_, index) => task(`T-${index}`, {
        tags: [`common-${index}`, "common-0", "common-1", "common-2", "common-3", "common-4", "common-5"],
        created_at: "2026-01-01T00:00:00.000Z",
      })),
      ...Array.from({ length: 8 }, (_, index) => task(`T-new-${index}`, {
        tags: [`recent-${index}`],
        created_at: `2026-02-${String(index + 1).padStart(2, "0")}T00:00:00.000Z`,
      })),
    ];

    expect(chooseTagShortlist(tasks)).toEqual([
      "common-0", "common-1", "common-2", "common-3", "common-4", "common-5",
      "recent-4", "recent-5", "recent-6", "recent-7",
    ]);
  });

  it("uses newest item then tag name to break usage ties, and name to break recency ties", () => {
    const popular = ["a", "z", "b", "c", "d", "e", "f", "g"];
    const tasks = [
      ...popular.flatMap((tag) => [
        task(`T-${tag}-old`, { tags: [tag], created_at: "2026-01-01T00:00:00.000Z" }),
        task(`T-${tag}-new`, { tags: [tag], created_at: tag === "z" ? "2026-02-03T00:00:00.000Z" : "2026-01-02T00:00:00.000Z" }),
      ]),
      task("T-latest", { tags: ["latest"], created_at: "2026-02-08T00:00:00.000Z" }),
      ...["same-a", "same-b", "same-c", "same-d"].map((tag) => task(`T-${tag}`, { tags: [tag], created_at: "2026-02-07T00:00:00.000Z" })),
      task("T-next", { tags: ["next"], created_at: "2026-02-06T00:00:00.000Z" }),
      task("T-old", { tags: ["old"], created_at: "2026-02-05T00:00:00.000Z" }),
    ];

    expect(chooseTagShortlist(tasks)).toEqual(["a", "b", "c", "d", "e", "latest", "same-a", "same-b", "same-c", "z"]);
  });

  it("returns every tag when there are ten or fewer", () => {
    const tasks = [task("T-1", { tags: ["z", "a", "m"] })];
    expect(chooseTagShortlist(tasks)).toEqual(["a", "m", "z"]);
  });

  it("ranks only tags from the selected project", () => {
    const tasks = [
      task("T-a", { project: "alpha", tags: ["shared", "alpha-only"] }),
      task("T-b", { project: "beta", tags: ["shared", "beta-only"] }),
    ];
    expect(chooseTagShortlist(tasks, "alpha")).toEqual(["alpha-only", "shared"]);
    expect(chooseTagShortlist(tasks)).toEqual(["alpha-only", "beta-only", "shared"]);
  });
});
