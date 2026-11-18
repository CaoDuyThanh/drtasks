import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ThemeToggle } from "@/components/ThemeToggle";

function prefersDark(dark: boolean) {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: dark && query.includes("dark"),
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
}

beforeEach(() => {
  localStorage.clear();
  document.documentElement.removeAttribute("data-theme");
});
afterEach(() => vi.unstubAllGlobals());

describe("ThemeToggle", () => {
  it("follows the system setting until the person chooses, then remembers the choice", () => {
    prefersDark(true);
    render(<ThemeToggle />);
    const button = screen.getByRole("button", { name: "Switch to light theme" });
    expect(document.documentElement).not.toHaveAttribute("data-theme"); // no choice yet: the CSS media query rules

    fireEvent.click(button);
    expect(document.documentElement).toHaveAttribute("data-theme", "light");
    expect(localStorage.getItem("drtasks-theme")).toBe("light");
    expect(screen.getByRole("button", { name: "Switch to dark theme" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Switch to dark theme" }));
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
    expect(localStorage.getItem("drtasks-theme")).toBe("dark");
  });

  it("starts from the remembered choice", () => {
    prefersDark(false);
    localStorage.setItem("drtasks-theme", "dark");
    render(<ThemeToggle />);
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
    expect(screen.getByRole("button", { name: "Switch to light theme" })).toBeInTheDocument();
  });

  it("ignores a stored value that is not a theme", () => {
    prefersDark(false);
    localStorage.setItem("drtasks-theme", "purple");
    render(<ThemeToggle />);
    expect(document.documentElement).not.toHaveAttribute("data-theme");
    expect(screen.getByRole("button", { name: "Switch to dark theme" })).toBeInTheDocument();
  });

  it("still works when localStorage throws (private window, blocked site data)", () => {
    prefersDark(false);
    const boom = () => {
      throw new Error("blocked");
    };
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(boom);
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(boom);
    render(<ThemeToggle />);
    fireEvent.click(screen.getByRole("button", { name: "Switch to dark theme" }));
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
    expect(screen.getByRole("button", { name: "Switch to light theme" })).toBeInTheDocument();
    vi.restoreAllMocks();
  });

  it("follows the system when nothing is stored and the system changes", () => {
    let listener: (() => void) | undefined;
    let dark = false;
    vi.stubGlobal("matchMedia", (query: string) => ({
      get matches() {
        return dark && query.includes("dark");
      },
      media: query,
      addEventListener: (_: string, fn: () => void) => (listener = fn),
      removeEventListener: () => {},
    }));
    render(<ThemeToggle />);
    expect(screen.getByRole("button", { name: "Switch to dark theme" })).toBeInTheDocument();
    dark = true;
    act(() => listener?.());
    expect(screen.getByRole("button", { name: "Switch to light theme" })).toBeInTheDocument();
  });
});
