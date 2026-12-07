import assert from "node:assert/strict";
import test from "node:test";
import type { PageResult, Region, TableStructure } from "../../api";
import {
  flattenPage,
  flattenTextRegions,
  mergeRetriedPage,
  replacePage,
  replacePageText,
  updateCellText,
  updateRegionText,
} from "./edits";

const BOX = { x0: 0, y0: 0, x1: 10, y1: 10 };

function region(text: string, kind: Region["kind"] = "text"): Region {
  return { kind, text, bbox: BOX, confidence: 0.9 };
}

function tableRegion(): Region {
  const table: TableStructure = {
    bbox: BOX,
    rows: 2,
    cols: 2,
    cells: [
      { row: 0, col: 0, row_span: 1, col_span: 1, bbox: BOX, text: "A" },
      { row: 0, col: 1, row_span: 1, col_span: 1, bbox: BOX, text: "B" },
      { row: 1, col: 0, row_span: 1, col_span: 1, bbox: BOX, text: "C" },
      { row: 1, col: 1, row_span: 1, col_span: 1, bbox: BOX, text: "" },
    ],
  };
  return { kind: "table", bbox: BOX, confidence: 0.9, table };
}

function page(index: number, text = `page ${index}`): PageResult {
  return {
    page_index: index,
    width: 100,
    height: 100,
    layout: { width: 100, height: 100, regions: [region(text)] },
    text,
    source: "ocr",
    rotation_degrees: 0,
    preprocess: [],
    error: null,
  };
}

test("replacePage swaps exactly one slot and leaves the input untouched", () => {
  const pages = [page(0), page(1), page(2)];
  const next = replacePage(pages, 1, page(1, "fixed"));
  assert.equal(next.length, 3);
  assert.equal(next[0], pages[0]);
  assert.equal(next[1].text, "fixed");
  assert.equal(next[2], pages[2]);
  assert.equal(pages[1].text, "page 1", "the original list must not be mutated");
});

test("a retried page keeps its position when the index already exists", () => {
  const pages = [page(0), page(1, "broken"), page(2)];
  const merged = mergeRetriedPage(pages, page(1, "fixed"));
  assert.deepEqual(
    merged.map((candidate) => candidate.page_index),
    [0, 1, 2],
  );
  assert.equal(merged[1].text, "fixed");
});

test("a retried page that was missing is inserted in page order", () => {
  const pages = [page(0), page(2)];
  const merged = mergeRetriedPage(pages, page(1, "recovered"));
  assert.deepEqual(
    merged.map((candidate) => candidate.page_index),
    [0, 1, 2],
  );
  assert.equal(merged[1].text, "recovered");
});

test("a retried last page does not reorder the document", () => {
  const pages = [page(0), page(1)];
  const merged = mergeRetriedPage(pages, page(7, "appended"));
  assert.deepEqual(
    merged.map((candidate) => candidate.page_index),
    [0, 1, 7],
  );
});

test("flattenPage keeps table rows tab-separated and drops empty ones", () => {
  const flat = flattenPage({
    ...page(0),
    layout: { width: 100, height: 100, regions: [region("intro"), tableRegion(), region("after")] },
  });
  assert.equal(flat, "intro\n\nA\tB\nC\t\n\nafter");
});

test("flattenTextRegions leaves tables to their own editor", () => {
  const flat = flattenTextRegions({
    ...page(0),
    layout: { width: 100, height: 100, regions: [region("one"), tableRegion(), region("two")] },
  });
  assert.equal(flat, "one\n\ntwo");
});

test("editing a table cell refreshes the page text without touching other cells", () => {
  const original = {
    ...page(0),
    layout: { width: 100, height: 100, regions: [tableRegion()] },
  };
  const updated = updateCellText(original, 0, 3, "D");
  const cells = updated.layout.regions[0].table?.cells ?? [];
  assert.equal(cells[3].text, "D");
  assert.equal(cells[0].text, "A");
  assert.equal(updated.text, "A\tB\nC\tD");
  assert.equal(original.layout.regions[0].table?.cells[3].text, "");
});

test("editing a text region refreshes the flat page text", () => {
  const original = page(0, "before");
  const updated = updateRegionText(original, 0, "after");
  assert.equal(updated.text, "after");
  assert.equal(original.text, "before");
});

test("replacePageText hands paragraphs back to the text regions in order", () => {
  const original = {
    ...page(0),
    layout: { width: 100, height: 100, regions: [region("a"), region("b")] },
  };
  const updated = replacePageText(original, "first\n\nsecond");
  assert.equal(updated.layout.regions[0].text, "first");
  assert.equal(updated.layout.regions[1].text, "second");
  assert.equal(updated.text, "first\n\nsecond");
});

test("extra paragraphs stay on the last region instead of being dropped", () => {
  const original = {
    ...page(0),
    layout: { width: 100, height: 100, regions: [region("a"), region("b")] },
  };
  const updated = replacePageText(original, "one\n\ntwo\n\nthree");
  assert.equal(updated.layout.regions[0].text, "one");
  assert.equal(updated.layout.regions[1].text, "two\n\nthree");
});
