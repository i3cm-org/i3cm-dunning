// Tests of the form's inputs (no browser):
//   node --experimental-strip-types --test test/*.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseFields, readFields } from "../i3cm/ui/fields.ts";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

test("fields: kind, optional inputs and the text of the label", () => {
  assert.deepEqual(parseFields("until:date note?:text"), [
    { name: "until", kind: "date", optional: false, text: "until" },
    { name: "note", kind: "text", optional: true, text: "note" },
  ]);
  assert.deepEqual(parseFields("date?:date:through"), [{ name: "date", kind: "date", optional: true, text: "through" }]);
  assert.deepEqual(parseFields(null), []);
});

test("parameters: numbers are numbers, empty optional inputs are left out, empty required ones are named", () => {
  const fields = parseFields("count:number first:date note?:text");
  assert.deepEqual(readFields(fields, { count: "3", first: "2027-01-15", note: " " }), { params: { count: 3, first: "2027-01-15" }, missing: [] });
  assert.deepEqual(readFields(fields, { count: "", first: "" }).missing, ["count", "first"]);
});

test("every form and button of the templates has its texts in both languages", () => {
  const html = read("i3cm/ui/invoicing.html");
  const keys = new Set(["invoicing-form-cancel", "invoicing-form-done"]);
  for (const [tag] of html.matchAll(/<invoicing-form [^>]*>/g)) {
    const attr = (name) => tag.match(new RegExp(` ${name}="([^"]*)"`))?.[1];
    keys.add(`invoicing-form-${attr("text") ?? attr("op")}`);
    for (const f of parseFields(attr("fields") ?? null)) keys.add(`invoicing-field-${f.text}`);
  }
  for (const [, key] of html.matchAll(/data-(?:confirm-)?label="(invoicing-[^"]*)"/g)) keys.add(key);
  for (const [, aspect, body] of html.matchAll(/<template data-aspect="(\w+)"[^>]*>([\s\S]*?)<\/template>/g))
    for (const [, key] of body.matchAll(/data-label="(?!invoicing-)(\w+)"/g)) keys.add(`invoicing-${aspect}--label-${key}`);
  for (const lang of ["de", "en"]) {
    const ftl = read(`i3cm/i18n/${lang}.ftl`);
    for (const key of keys) assert.match(ftl, new RegExp(`^${key} = .`, "m"), `${lang}: ${key}`);
  }
});
