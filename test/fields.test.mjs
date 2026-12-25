// Tests of the form's inputs (no browser):
//   node --experimental-strip-types --test test/*.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { blank, countable, decimal, customerLabel, emptyRow, lines, shown } from "../i3cm/ui/draft.ts";
import { issueAll } from "../i3cm/ui/batch.ts";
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
  assert.deepEqual(readFields(parseFields("reason:text fees:check"), { reason: "typo", fees: "false" }), { params: { reason: "typo", fees: false }, missing: [] });
});

test("every form and button of the templates has its texts in both languages", () => {
  const html = read("i3cm/ui/invoicing.html");
  const keys = new Set(["invoicing-form-missing", "invoicing-form-cancel", "invoicing-form-done", "invoicing-form-send", "invoicing-form-seen"]);
  for (const [tag] of html.matchAll(/<invoicing-form [^>]*>/g)) {
    const attr = (name) => tag.match(new RegExp(` ${name}="([^"]*)"`))?.[1];
    keys.add(`invoicing-form-${attr("text") ?? attr("op")}`);
    for (const f of parseFields(attr("fields") ?? null)) keys.add(`invoicing-field-${f.text}`);
  }
  for (const [, key] of html.matchAll(/data-(?:confirm-)?label="(invoicing-[^"]*)"/g)) keys.add(key);
  for (const [, aspect, body] of html.matchAll(/<template data-aspect="(\w+)"[^>]*>([\s\S]*?)<\/template>/g))
    for (const [, key] of body.matchAll(/data-label="(?!invoicing-)(\w+)"/g)) keys.add(`invoicing-${aspect}--label-${key}`);
  for (const [, key] of read("i3cm/ui/editor.ts").matchAll(/this\.text\("(\w+)"\)/g)) keys.add(`invoicing-editor-${key}`);
  for (const [, key] of read("i3cm/ui/waiting.ts").matchAll(/this\.text\("(\w+)"\)/g)) keys.add(`invoicing-waiting-${key}`);
  for (const h of ["number", "text", "customer", "date", "amount", "result"]) keys.add(`invoicing-waiting-${h}`);
  const reasons = [...read("ops/logic/src/run.rs").matchAll(/(?:no|push)\("(\w+)"\)/g), ...read("ops/logic/src/issue.rs").matchAll(/"((?:issuer|customer)\.\w+)"/g)];
  assert.ok(reasons.length > 12);
  for (const [, why] of reasons) keys.add(`invoicing-waiting-why-${why.replace(".", "-")}`);
  for (const lang of ["de", "en"]) {
    const ftl = read(`i3cm/i18n/${lang}.ftl`);
    for (const key of keys) assert.match(ftl, new RegExp(`^${key} = .`, "m"), `${lang}: ${key}`);
  }
});

test("numbers are read with a comma or a point and shown in the person's language", () => {
  for (const [typed, value] of [["12,5", "12.5"], ["12.5", "12.5"], ["1.234,50", "1234.50"], ["1,234.50", "1234.50"], ["1 234", "1234"], ["-3", "-3"], ["", null], ["1,2,3", null], ["x", null], ["0,1234567", null]])
    assert.equal(decimal(typed), value, typed);
  for (const [typed, lang, value] of [["1.500", "de", null], ["1,500", "de", "1.500"], ["1,500", "en", null], ["1.500", "en", "1.500"], ["0.125", "de", "0.125"], ["33,335", "de", "33.335"], ["1.500,00", "de", "1500.00"]])
    assert.equal(decimal(typed, lang), value, `${typed} ${lang}`);
  assert.equal(shown("33.335000", "de", 2), "33,335");
  assert.equal(shown("15.000000", "en", 2), "15.00");
  assert.equal(shown("3.000000", "de"), "3");
  assert.equal(shown(undefined, "de"), "");
});

test("a row nobody filled in is left out, a stored one never", () => {
  assert.ok(blank(emptyRow("a")) && !blank({ ...emptyRow(), id: "l" }) && !countable(emptyRow("a")));
  const row = { ...emptyRow("a"), description: " Work ", quantity: "2,5", unitPrice: "40" };
  assert.ok(countable(row));
  assert.deepEqual(lines([row]), [{ description: "Work", quantity: "2.5", unit: "", unitPrice: "40", priceIncludesTax: false, account: "a" }]);
});

test("customers are named as on their invoices, with what tells them apart", () => {
  assert.equal(customerLabel({ number: "7", city: "Berlin" }, { firstName: "Erika", lastName: "Muster" }, {}), "Erika Muster (7, Berlin)");
  assert.equal(customerLabel({ name: "Household" }, { lastName: "Muster" }, {}), "Household");
  assert.equal(customerLabel({ city: "Berlin" }, {}, { name: "Acme" }), "Acme (Berlin)");
});

test("one bad entry does not stop the others, any other error ends the run", async () => {
  const ids = Array.from({ length: 20 }, (_, i) => `e${i}`);
  const run = async (bad, status) => {
    const [done, failed] = [[], []];
    const call = async (some) => {
      if (some.includes(bad)) throw Object.assign(new Error("no"), { status });
      const [now, left] = [some.slice(0, 5), some.slice(5)];
      return { issued: now.map((id) => ({ id, number: "R" })), skipped: [], left };
    };
    await issueAll(ids, call, { answer: (a) => done.push(...a.issued.map((x) => x.id)), failed: (id) => failed.push(id), going: () => done.length < 100 });
    return { done, failed };
  };
  const { done, failed } = await run("e9", 409);
  assert.deepEqual(failed, ["e9"]);
  assert.deepEqual([...done].sort(), ids.filter((i) => i !== "e9").sort());
  await assert.rejects(run("e9", 500));
  // somebody took the number at the same moment: the second try goes through
  const got = [];
  let clash = 2;
  await issueAll(["a", "b"], async (some) => {
    if (clash-- > 0) throw Object.assign(new Error("not unique"), { status: 409 });
    return { issued: some.map((id) => ({ id, number: "R" })), skipped: [], left: [] };
  }, { answer: (a) => got.push(...a.issued.map((x) => x.id)), failed: () => assert.fail("told as failed"), going: () => true });
  assert.deepEqual(got, ["a", "b"]);
  // what would meet every entry is asked once
  let calls = 0;
  await assert.rejects(issueAll(ids, async () => {
    calls += 1;
    throw Object.assign(new Error("no"), { status: 422, error_id: "invoicing.bad_date" });
  }, { answer: () => {}, failed: () => assert.fail("told as failed"), going: () => true }));
  assert.equal(calls, 1);
  let asked = 0;
  await issueAll(ids, async (some) => ({ issued: [], skipped: some.map((id) => ({ id, why: [] })), left: [] }), { answer: () => { asked += 1; }, failed: () => {}, going: () => asked < 1 });
  assert.equal(asked, 1);
});
