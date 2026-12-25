import { I3cmElement, el, fetchAll, loadBatches } from "@i3cm/ui";
import { issueAll } from "./batch.ts";
import type { Answer } from "./batch.ts";
import { customerLabel, shown } from "./draft.ts";

interface Part { type: string; attributes?: Record<string, unknown> }
interface View { id: string; parts?: Part[]; references?: Record<string, string[]> }
interface Row { id: string; text: string; number: string; date: string; customer: string; cents: number; currency: string; box: HTMLInputElement; note: HTMLElement }

const of = (v: View | undefined, type: string): Record<string, unknown> => v?.parts?.find((p) => p.type === type)?.attributes ?? {};
const str = (v: unknown): string => (typeof v === "string" ? v : "");
/** Whole cents of an amount such as `12.5`, without the errors of binary fractions. */
const cents = (amount: string): number => Math.round(Number(amount) * 100);

/**
 * `<invoicing-waiting>`: the journal entries that wait for their invoice, as far as the person reads
 * them, and issuing the chosen ones. What was not done stays in the list and can be issued later.
 */
export class WaitingElement extends I3cmElement {
  private loaded = false;
  private running = false;
  private rows: Row[] = [];
  private sum = el("p", { "aria-live": "polite" });
  private status = el("p", { role: "status" });
  private alert = el("p", { role: "alert" });
  private day = el("input", { type: "date", name: "date" }) as HTMLInputElement;
  private start = el("button", { type: "button", onclick: () => void this.run() }) as HTMLButtonElement;
  private stop = el("button", { type: "button", onclick: () => { this.running = false; } }) as HTMLButtonElement;

  override update(): void {
    // the frame calls again on a change of theme: what was chosen stays
    if (typeof this.api !== "function" || this.loaded) return;
    this.loaded = true;
    void this.load();
  }

  disconnectedCallback(): void {
    this.running = false;
  }

  private text(key: string): string {
    return this.t(`invoicing-waiting-${key}`);
  }

  private async post(path: string, json: unknown): Promise<unknown> {
    const answer = await this.api(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(json) });
    return answer.json();
  }

  private async load(): Promise<void> {
    try {
      const { items, truncated } = await fetchAll<{ id: string }>(this.api, "/v1/types/accounting:JournalEntry/objects?attr=invoiceState&eq=pending", { pageSize: 500, maxPages: 2 });
      const entries: View[] = [];
      for (let i = 0; i < items.length; i += 50) {
        const got = (await this.post("/v1/objects/batch", { ids: items.slice(i, i + 50).map((x) => x.id), references: true })) as { objects: View[] };
        entries.push(...got.objects);
      }
      const end = (name: string): string[] => [...new Set(entries.flatMap((e) => e.references?.[name] ?? []))];
      const [people, lines] = await Promise.all([loadBatches<View>(this.api, end("debtor")), loadBatches<View>(this.api, end("lines"))]);
      const debtors = new Map(people.map((v) => [v.id, customerLabel(of(v, "accounting:Debtor"), of(v, "base:Person"), of(v, "base:Company"))]));
      const booked = new Map(lines.map((v) => [v.id, of(v, "accounting:JournalLine")]));
      this.rows = entries.map((e) => {
        const a = of(e, "accounting:JournalEntry");
        const debit = (e.references?.lines ?? []).map((l) => booked.get(l)).filter((l) => l?.side === "debit").map((l) => l?.amount as { amount: string; currency: string });
        const box = el("input", { type: "checkbox", "aria-label": `${str(a.documentNumber)} ${str(a.text)}`, onchange: () => this.count() }) as HTMLInputElement;
        box.checked = true;
        return { id: e.id, text: str(a.text), number: str(a.documentNumber), date: str(a.documentDate), customer: debtors.get(e.references?.debtor?.[0] ?? "") ?? "",
          cents: debit.reduce((s, m) => s + cents(m.amount), 0), currency: debit[0]?.currency ?? "EUR", box, note: el("td") };
      }).sort((x, y) => x.date.localeCompare(y.date) || x.number.localeCompare(y.number));
      this.draw(truncated);
    } catch (e) {
      this.replaceChildren(this.alert);
      this.problem(e);
    }
  }

  private problem(e: unknown): void {
    const err = e as { description?: string | null; message?: string };
    this.alert.textContent = err.description ?? err.message ?? String(e);
  }

  private money(value: number, currency: string): string {
    return `${shown((value / 100).toFixed(2), this.lang, 2)} ${currency}`;
  }

  private draw(truncated: boolean): void {
    if (this.rows.length === 0) return this.replaceChildren(el("p", null, this.text("none")), this.status, this.alert);
    const all = el("input", { type: "checkbox", "aria-label": this.text("all"), onchange: () => {
      for (const r of this.rows) if (!r.box.disabled) r.box.checked = all.checked;
      this.count();
    } }) as HTMLInputElement;
    all.checked = true;
    this.start.textContent = this.text("issue");
    this.stop.textContent = this.text("stop");
    this.stop.hidden = true;
    const heads = ["number", "text", "customer", "date", "amount", "result"];
    this.replaceChildren(
      ...(truncated ? [el("p", null, this.text("truncated"))] : []),
      el("p", null, el("label", null, `${this.text("invoiceDate")} `, this.day)),
      this.sum, el("p", null, this.start, " ", this.stop), this.status, this.alert,
      el("table", null,
        el("thead", null, el("tr", null, el("th", null, all), ...heads.map((h) => el("th", { scope: "col" }, this.text(h))))),
        el("tbody", null, ...this.rows.map((r) => el("tr", null, el("td", null, r.box), el("td", null, r.number), el("td", null, r.text), el("td", null, r.customer),
          el("td", null, r.date), el("td", { style: "text-align: right" }, this.money(r.cents, r.currency)), r.note)))));
    this.count();
  }

  private chosen(): Row[] {
    return this.rows.filter((r) => r.box.checked && !r.box.disabled);
  }

  private count(): void {
    // while it runs, the sum says what was started
    if (this.running) return void (this.start.disabled = true);
    const sums = new Map<string, number>();
    const chosen = this.chosen();
    for (const r of chosen) sums.set(r.currency, (sums.get(r.currency) ?? 0) + r.cents);
    this.sum.textContent = `${this.text("chosen")}: ${chosen.length}${chosen.length > 0 ? ` (${[...sums].map(([c, v]) => this.money(v, c)).join(", ")})` : ""}`;
    this.start.disabled = this.running || chosen.length === 0;
  }

  private async run(): Promise<void> {
    const chosen = this.chosen();
    if (this.running || chosen.length === 0 || !confirm(`${this.text("confirm")} (${chosen.length})`)) return;
    const rows = new Map(chosen.map((r) => [r.id, r]));
    let [done, open] = [0, 0];
    const tell = (): void => { this.status.textContent = `${this.text("done")}: ${done} / ${chosen.length}${open > 0 ? `, ${this.text("open")}: ${open}` : ""}`; };
    this.running = true;
    this.alert.textContent = "";
    this.stop.hidden = false;
    for (const r of this.rows) r.box.toggleAttribute("disabled", true);
    this.count();
    tell();
    const finished = new Set<string>();
    const date = this.day.value;
    try {
      await issueAll(chosen.map((r) => r.id), async (ids) => (await this.post("/v1/modules/invoicing/ops/issueWaiting", { ids, ...(date ? { date } : {}) })) as Answer, {
        going: () => this.running,
        answer: (a) => {
          for (const x of a.issued) {
            const row = rows.get(x.id);
            if (row) [row.note.textContent, row.box.checked] = [x.number, false];
            finished.add(x.id);
            done += 1;
          }
          for (const x of a.skipped) {
            const row = rows.get(x.id);
            if (row) row.note.textContent = x.why.map((w) => this.text(`why-${w.replace(".", "-")}`)).join(", ");
            open += 1;
          }
          tell();
        },
        failed: (id, e) => {
          const row = rows.get(id);
          if (row) row.note.textContent = (e as { description?: string }).description ?? String(e);
          open += 1;
          tell();
        },
      });
    } catch (e) {
      this.problem(e);
    } finally {
      this.running = false;
      this.stop.hidden = true;
      // an issued one stays in sight with its number, but is not chosen again
      this.rows = this.rows.filter((r) => !finished.has(r.id));
      for (const r of this.rows) r.box.disabled = false;
      this.count();
    }
  }
}
