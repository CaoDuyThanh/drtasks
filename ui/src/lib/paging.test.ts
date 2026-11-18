import { describe, expect, it } from "vitest";
import { clampPage, DEFAULT_PAGE_SIZE, pageCount, pageForRow, PAGE_SIZES, pagingParams, pageRange, parsePage, parsePageSize } from "@/lib/paging";

describe("page size", () => {
  it("is 25, 50 or 100, and 50 by default", () => {
    expect(PAGE_SIZES).toEqual([25, 50, 100]);
    expect(DEFAULT_PAGE_SIZE).toBe(50);
  });

  it.each([
    ["25", 25],
    ["50", 50],
    ["100", 100],
    [null, 50],
    ["", 50],
    ["7", 50],
    ["abc", 50],
    ["-25", 50],
    ["25.5", 50],
    ["1000000", 50],
  ])("reads %j as %i", (raw, size) => {
    expect(parsePageSize(raw)).toBe(size);
  });
});

describe("the page number from the URL", () => {
  it.each([
    ["1", 1],
    ["2", 2],
    ["37", 37],
    [null, 1],
    ["", 1],
    ["0", 1],
    ["-3", 1],
    ["2.5", 1],
    ["abc", 1],
    ["1e3", 1],
    ["99999999999999999999", 1],
  ])("reads %j as %i", (raw, page) => {
    expect(parsePage(raw)).toBe(page);
  });
});

describe("how many pages", () => {
  it("is at least one, also for nothing to show", () => {
    expect(pageCount(0, 50)).toBe(1);
    expect(pageCount(1, 50)).toBe(1);
    expect(pageCount(50, 50)).toBe(1);
    expect(pageCount(51, 50)).toBe(2);
    expect(pageCount(230, 50)).toBe(5);
    expect(pageCount(230, 25)).toBe(10);
    expect(pageCount(230, 100)).toBe(3);
  });

  it("clamps a page to the nearest one that exists", () => {
    expect(clampPage(1, 5)).toBe(1);
    expect(clampPage(5, 5)).toBe(5);
    expect(clampPage(6, 5)).toBe(5);
    expect(clampPage(99, 5)).toBe(5);
    expect(clampPage(0, 5)).toBe(1);
    expect(clampPage(-4, 5)).toBe(1);
    expect(clampPage(3, 1)).toBe(1);
  });
});

describe("the rows on a page", () => {
  it("are numbered from 1, the last page is short", () => {
    expect(pageRange(1, 50, 230)).toEqual({ from: 1, to: 50 });
    expect(pageRange(2, 50, 230)).toEqual({ from: 51, to: 100 });
    expect(pageRange(5, 50, 230)).toEqual({ from: 201, to: 230 });
    expect(pageRange(1, 50, 7)).toEqual({ from: 1, to: 7 });
    expect(pageRange(1, 50, 0)).toEqual({ from: 0, to: 0 });
  });

  it("the page of a row, so a new page size keeps the first row of the old page in view", () => {
    expect(pageForRow(51, 25)).toBe(3);
    expect(pageForRow(51, 100)).toBe(1);
    expect(pageForRow(101, 50)).toBe(3);
    expect(pageForRow(1, 25)).toBe(1);
    expect(pageForRow(0, 25)).toBe(1);
  });
});

describe("the URL parameters", () => {
  it("leave out what is the default, so a plain backlog has a plain address", () => {
    expect(pagingParams(1, 50)).toEqual({ page: null, size: null });
    expect(pagingParams(3, 50)).toEqual({ page: "3", size: null });
    expect(pagingParams(1, 25)).toEqual({ page: null, size: "25" });
    expect(pagingParams(2, 100)).toEqual({ page: "2", size: "100" });
  });
});
