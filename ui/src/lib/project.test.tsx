import { act, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, useLocation } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { storedProject, useProjectSelection } from "./project";

let api: ReturnType<typeof useProjectSelection>;
function Probe() {
  api = useProjectSelection();
  const { pathname, search } = useLocation();
  return (
    <>
      <output data-testid="url">{pathname + search}</output>
      <output data-testid="project">{api.project ?? "(all)"}</output>
    </>
  );
}
const setup = (url: string) =>
  render(
    <MemoryRouter initialEntries={[url]}>
      <Probe />
    </MemoryRouter>,
  );
const url = () => screen.getByTestId("url").textContent;
const project = () => screen.getByTestId("project").textContent;

beforeEach(() => localStorage.clear());
afterEach(() => vi.restoreAllMocks());

describe("useProjectSelection", () => {
  it("uses the project in the URL and remembers it", async () => {
    setup("/?project=drtasks");
    expect(project()).toBe("drtasks");
    await waitFor(() => expect(localStorage.getItem("drtasks-project")).toBe("drtasks"));
  });

  it("puts the remembered project into the URL of the backlog and the board on first load", async () => {
    localStorage.setItem("drtasks-project", "drtasks");
    setup("/?status=done");
    await waitFor(() => expect(url()).toBe("/?status=done&project=drtasks"));
    expect(project()).toBe("drtasks");
  });

  it("does the same on the board", async () => {
    localStorage.setItem("drtasks-project", "website");
    setup("/kanban?lane=role");
    await waitFor(() => expect(url()).toBe("/kanban?lane=role&project=website"));
  });

  it("does the same on the Gantt chart", async () => {
    localStorage.setItem("drtasks-project", "website");
    setup("/gantt?zoom=day");
    await waitFor(() => expect(url()).toBe("/gantt?zoom=day&project=website"));
  });

  it("does not rewrite the URL of other pages, but still reports the remembered project", () => {
    localStorage.setItem("drtasks-project", "drtasks");
    setup("/sessions");
    expect(url()).toBe("/sessions");
    expect(project()).toBe("drtasks");
  });

  it("the project in the URL wins over the remembered one, and replaces it", async () => {
    localStorage.setItem("drtasks-project", "drtasks");
    setup("/?project=website");
    expect(project()).toBe("website");
    await waitFor(() => expect(localStorage.getItem("drtasks-project")).toBe("website"));
    expect(url()).toBe("/?project=website");
  });

  it("remembers 'all projects' too: clearing the project is not undone on the next load", async () => {
    localStorage.setItem("drtasks-project", "");
    setup("/");
    expect(url()).toBe("/");
    expect(project()).toBe("(all)");
  });

  it("select() changes the URL and the memory", async () => {
    setup("/?kind=bug");
    act(() => api.select("website"));
    expect(url()).toBe("/?kind=bug&project=website");
    await waitFor(() => expect(localStorage.getItem("drtasks-project")).toBe("website"));
    act(() => api.select(""));
    expect(url()).toBe("/?kind=bug");
    await waitFor(() => expect(localStorage.getItem("drtasks-project")).toBe(""));
    expect(project()).toBe("(all)");
  });

  it("works when localStorage throws", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    setup("/?project=drtasks");
    expect(project()).toBe("drtasks");
    act(() => api.select("other"));
    expect(url()).toBe("/?project=other");
    expect(storedProject()).toBeNull();
  });
});
