import { render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it } from "vitest";
import { Markdown } from "./Markdown";

function md(text: string) {
  return render(
    <MemoryRouter>
      <Markdown>{text}</Markdown>
    </MemoryRouter>,
  );
}

const HOSTILE = [
  "before <script>alert(1)</script> after",
  "<img src=x onerror=alert(1)>",
  "[x](javascript:alert(1))",
  "[y](JaVaScRiPt:alert(2))",
  "[z](data:text/html,<script>alert(3)</script>)",
  "![remote](https://evil.example/pixel.png)",
  "![](http://evil.example/tracker.gif)",
  '<a href="javascript:alert(4)" onclick="alert(5)">raw link</a>',
  "<iframe src=//evil.example></iframe>",
  "<svg onload=alert(6)></svg>",
].join("\n\n");

describe("Markdown security", () => {
  it("renders no executable element, no event handler and no remote image", () => {
    const { container } = md(HOSTILE);
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("iframe, object, embed, svg, style, link, form")).toBeNull();
    expect(container.querySelector("[src]")).toBeNull();
    for (const el of container.querySelectorAll("*")) {
      for (const attr of el.getAttributeNames()) expect(attr, `${el.tagName} ${attr}`).not.toMatch(/^on/i);
    }
    expect(container.innerHTML).not.toMatch(/javascript:/i);
    expect(container.innerHTML).not.toMatch(/data:text/i);
  });

  it("keeps the readable text of a refused link and does not make it clickable", () => {
    md("[click me](javascript:alert(1))");
    expect(screen.getByText("click me")).toBeInTheDocument();
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
  });

  it("the text around raw HTML survives", () => {
    md("before <script>alert(1)</script> after");
    expect(document.body.textContent).toContain("before");
    expect(document.body.textContent).toContain("after");
  });

  it("opens every remaining link in a new tab with rel noopener noreferrer", () => {
    md("[a](https://example.com/a) and [b](http://example.com/b) and <https://example.com/auto> and [m](mailto:me@example.com)");
    const links = screen.getAllByRole("link");
    expect(links).toHaveLength(4);
    for (const link of links) {
      expect(link).toHaveAttribute("target", "_blank");
      expect(link).toHaveAttribute("rel", "noopener noreferrer");
    }
  });

  it("shows a remote image as its alt text with a link, and loads nothing", () => {
    const { container } = md("![A chart of the points](https://example.com/chart.png)");
    expect(container.querySelector("img")).toBeNull();
    const link = screen.getByRole("link", { name: /A chart of the points/ });
    expect(link).toHaveAttribute("href", "https://example.com/chart.png");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(link).toHaveAttribute("target", "_blank");
  });

  it("shows an image without alt text and an image with another protocol as plain text", () => {
    const { container } = md("![](https://example.com/a.png)\n\n![local](file:///etc/passwd)\n\n![data](data:image/png;base64,AAAA)");
    expect(container.querySelector("img")).toBeNull();
    expect(screen.getByRole("link", { name: /image/i })).toHaveAttribute("href", "https://example.com/a.png");
    expect(screen.getAllByRole("link")).toHaveLength(1);
    expect(screen.getByText(/local/)).toBeInTheDocument();
  });

  it("links to another task inside the app, in the same tab", () => {
    md("see [T-5](/task/T-5) and [other](/etc/passwd) and [rel](docs/x.md)");
    const link = screen.getByRole("link", { name: "T-5" });
    expect(link).toHaveAttribute("href", "/task/T-5");
    expect(link).not.toHaveAttribute("target");
    expect(screen.getAllByRole("link")).toHaveLength(1);
  });
});

describe("Markdown rendering", () => {
  it("renders headings one level lower, so the page keeps one h1", () => {
    md("# One\n\n## Two\n\n### Three\n\n#### Four\n\n###### Six");
    expect(screen.queryByRole("heading", { level: 1 })).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "One", level: 3 })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Two", level: 4 })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Three", level: 5 })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Four", level: 6 })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Six", level: 6 })).toBeInTheDocument();
  });

  it("starts at h3 whatever level the text starts with, and keeps the steps between its headings", () => {
    md("## Problem\n\nx\n\n#### Detail\n\ny");
    expect(screen.getByRole("heading", { name: "Problem", level: 3 })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Detail", level: 5 })).toBeInTheDocument();
  });

  it("does not count a # inside a code block as a heading", () => {
    md("```\n# not a heading\n```\n\n### Real");
    expect(screen.getByRole("heading", { name: "Real", level: 3 })).toBeInTheDocument();
  });

  it("renders numbered and bulleted lists, nested", () => {
    const { container } = md("1. first\n2. second\n   - nested a\n   - nested b\n3. third");
    const ordered = container.querySelector("ol")!;
    expect(ordered).not.toBeNull();
    expect([...ordered.children].map((li) => li.firstChild?.textContent?.trim())).toEqual(["first", "second", "third"]);
    const nested = ordered.querySelector("ul")!;
    expect(within(nested).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["nested a", "nested b"]);
  });

  it("renders a fenced code block as a scrollable pre, and inline code", () => {
    const { container } = md("Run `cargo test` now:\n\n```rust\nfn main() {\n    println!(\"hi <b>\");\n}\n```");
    const pre = container.querySelector("pre")!;
    expect(pre).not.toBeNull();
    expect(pre.className).toMatch(/overflow-x-auto/);
    expect(pre.textContent).toContain('println!("hi <b>");');
    expect(pre.querySelector("b")).toBeNull(); // text, not markup
    const inline = screen.getByText("cargo test");
    expect(inline.tagName).toBe("CODE");
    expect(inline.closest("pre")).toBeNull();
  });

  it("renders a GFM table inside a scroll wrapper", () => {
    const { container } = md("| Name | Points |\n| --- | ---: |\n| a | 2 |\n| b | 3 |");
    const table = screen.getByRole("table");
    expect(within(table).getAllByRole("columnheader").map((h) => h.textContent)).toEqual(["Name", "Points"]);
    expect(within(table).getAllByRole("row")).toHaveLength(3);
    expect(table.parentElement?.className).toMatch(/overflow-x-auto/);
    expect(container.querySelector("td[style], td[align]")).not.toBeNull(); // right-aligned column
  });

  it("renders GFM strikethrough, task lists and autolinks", () => {
    const { container } = md("~~old~~\n\n- [x] done\n- [ ] open\n\nhttps://example.com/x");
    expect(container.querySelector("del")?.textContent).toBe("old");
    const boxes = screen.getAllByRole("checkbox");
    expect(boxes).toHaveLength(2);
    expect(boxes[0]).toBeChecked();
    expect(boxes[0]).toBeDisabled(); // read-only
    expect(screen.getByRole("link", { name: "https://example.com/x" })).toBeInTheDocument();
  });

  it("renders paragraphs, emphasis, quotes and rules", () => {
    const { container } = md("a **bold** and *italic*\n\n> quoted\n\n---\n\nlast");
    expect(container.querySelector("strong")?.textContent).toBe("bold");
    expect(container.querySelector("em")?.textContent).toBe("italic");
    expect(container.querySelector("blockquote")?.textContent).toContain("quoted");
    expect(container.querySelector("hr")).not.toBeNull();
  });

  it("renders nothing for an empty text", () => {
    const { container } = md("");
    expect(container).toBeEmptyDOMElement();
  });

  it("keeps a very long unbroken word from stretching the page", () => {
    const { container } = md("x".repeat(500));
    expect((container.firstElementChild as HTMLElement).className).toMatch(/break-words/);
  });
});
