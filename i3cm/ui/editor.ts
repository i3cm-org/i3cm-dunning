import { I3cmElement, el, fetchAll, loadBatches } from "@i3cm/ui";
import { blank, countable, customerLabel, decimal, emptyRow, lines, shown } from "./draft.ts";
import type { Head, Row } from "./draft.ts";

interface Part { type: string; attributes?: Record<string, unknown> }
interface View { id: string; parts?: Part[]; references?: Record<string, string[]>; _version?: number }
interface Summary { id: string; displayName?: string }
interface Sums { amounts: string[]; net: string; total: string; taxes: Array<{ rate: string; tax: string }> }

const HEAD: Array<[keyof Head, "text" | "date"]> = [
  ["subject", "text"], ["serviceStart", "date"], ["serviceEnd", "date"], ["date", "date"], ["dueDate", "date"], ["orderReference", "text"],
];
const of = (v: View | undefined, type: string): Record<string, unknown> => v?.parts?.find((p) => p.type === type)?.attributes ?? {};
const str = (v: unknown): string => (typeof v === "string" ? v : "");

/**
 * `<invoicing-editor>`: an invoice with its positions. On the page `entry` it writes a new draft, at a
 * draft it changes that one. The server adds up while somebody types; saving is one order.
 * Issuing is offered here, without unsaved changes and for the version read, so what is issued is what
 * was seen.
 */
export class EditorElement extends I3cmElement {
  private loaded: string | null | undefined;
  private head: Head = { customer: "", subject: "", serviceStart: "", serviceEnd: "", date: "", dueDate: "", orderReference: "" };
  private rows: Row[] = [];
  private version: number | undefined;
  private customers = new Map<string, string>();
  private accounts: Array<{ id: string; label: string }> = [];
  private dirty = false;
  private busy = false;
  private seq = 0;
  private currency = "EUR";
  private truncated = false;
  private form = el("fieldset", { style: "border: 0; margin: 0; padding: 0; min-width: 0" });
  private timer: ReturnType<typeof setTimeout> | undefined;
  private key = "";
  private body = el("tbody");
  private totals = el("div", { "aria-live": "polite" });
  private status = el("div", { role: "alert" });
  private saveButton = el("button", { type: "submit" });
  private issueButton = el("button", { type: "button" });

  override update(): void {
    const id = this.context?.id ?? null;
    // the frame calls again on a change of theme: what was typed stays
    if (typeof this.api !== "function" || this.loaded === id) return;
    this.loaded = id;
    void this.load(id);
  }

  private text(key: string): string {
    return this.t(`invoicing-editor-${key}`);
  }

  private newKey(): void {
    this.key = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");
  }

  private async post(op: string, json: unknown, key?: string): Promise<Record<string, unknown>> {
    const answer = await this.api(`/v1/modules/invoicing/ops/${op}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...(key ? { "Idempotency-Key": key } : {}) },
      body: JSON.stringify(json),
    });
    return (await answer.json()) as Record<string, unknown>;
  }

  private async load(id: string | null): Promise<void> {
    try {
      const [debtors, revenue] = await Promise.all([
        fetchAll<Summary>(this.api, "/v1/types/accounting:Debtor/objects", { pageSize: 1000, maxPages: 10 }),
        fetchAll<Summary>(this.api, "/v1/types/accounting:Account/objects?attr=kind&eq=revenue", { pageSize: 1000, maxPages: 2 }),
      ]);
      this.truncated = debtors.truncated;
      this.customers = new Map();
      for (const v of await loadBatches<View>(this.api, debtors.items.map((d) => d.id))) {
        this.addCustomer(v);
      }
      this.accounts = (await loadBatches<View>(this.api, revenue.items.map((r) => r.id)))
        .map((v) => ({ id: v.id, a: of(v, "accounting:Account") }))
        .filter(({ a }) => a.active !== false && str(a.vatCategory) !== "")
        .map(({ id, a }) => ({ id, label: `${str(a.number)} ${str(a.name)}${a.vatRate ? ` (${shown(a.vatRate, this.lang)} %)` : ""}` }))
        .sort((x, y) => x.label.localeCompare(y.label));
      if (this.accounts.length === 0) {
        // readers have no account to choose from either, and nothing to edit
        return this.replaceChildren(el("p", null, this.text("noAccounts")));
      }
      if (id) {
        // an issued invoice cannot be changed: nothing to edit
        if (!(await this.read(id))) return this.replaceChildren();
      } else {
        this.rows = [emptyRow(this.first())];
        this.head.serviceStart = new Date().toLocaleDateString("sv-SE");
      }
      if (this.loaded !== id) return;
      this.newKey();
      this.draw();
      this.count();
    } catch (e) {
      this.replaceChildren(this.status);
      this.problem(e);
    }
  }

  private addCustomer(v: View): string {
    let label = customerLabel(of(v, "accounting:Debtor"), of(v, "base:Person"), of(v, "base:Company")) || v.id;
    if (this.customers.has(label)) label += ` ${v.id.slice(0, 8)}`;
    this.customers.set(label, v.id);
    return label;
  }

  private first(): string {
    return this.accounts.length === 1 ? (this.accounts[0]?.id ?? "") : "";
  }

  /** The draft with its positions, all of them; false if it is none any more. */
  private async read(id: string): Promise<boolean> {
    const [view] = await this.batch([id]);
    const inv = of(view, "invoicing:Invoice");
    if (inv.status !== "draft") return false;
    const customer = view?.references?.customer?.[0];
    this.version = view?._version;
    for (const [k] of HEAD) this.head[k] = str(inv[k]);
    this.currency = str(inv.currency) || "EUR";
    let label = [...this.customers].find(([, v]) => v === customer)?.[0];
    if (!label && customer) {
      const [more] = await this.batch([customer]);
      if (more) label = this.addCustomer(more);
    }
    this.head.customer = label ?? "";
    const { items } = await fetchAll<Summary>(this.api, `/v1/objects/${id}/ends/lines`, { pageSize: 1000, maxPages: 1 });
    const found = await this.batch(items.map((l) => l.id));
    this.rows = found
      .map((v) => ({ v, l: of(v, "invoicing:Line") }))
      .sort((a, b) => Number(a.l.position) - Number(b.l.position))
      .map(({ v, l }) => ({
        id: v.id, description: str(l.description), quantity: shown(l.quantity, this.lang), unit: str(l.unit),
        unitPrice: shown(l.unitPrice, this.lang, 2), priceIncludesTax: l.priceIncludesTax === true, account: v.references?.account?.[0] ?? "",
      }));
    // what cannot be shown must be chosen anew: until then nothing is issued
    const known = new Set(this.accounts.map((a) => a.id));
    const lost = this.rows.filter((r) => !known.has(r.account));
    for (const r of lost) r.account = "";
    this.dirty = lost.length > 0 || !label;
    return true;
  }

  private async batch(ids: string[]): Promise<View[]> {
    const out: View[] = [];
    for (let i = 0; i < ids.length; i += 50) {
      const answer = await this.api("/v1/objects/batch", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ ids: ids.slice(i, i + 50), references: true }),
      });
      out.push(...((await answer.json()) as { objects: View[] }).objects);
    }
    return out;
  }

  private problem(e: unknown): void {
    const err = e as { description?: string | null; hint?: string | null; message?: string };
    this.status.replaceChildren(el("div", null, err.description ?? err.message ?? String(e)), ...(err.hint ? [el("div", null, err.hint)] : []));
  }

  private draw(): void {
    const names = `invoicing-customers-${this.context?.id ?? "new"}`;
    const field = (key: string, input: HTMLElement): HTMLElement => el("div", null, el("label", null, `${this.text(key)} `, input));
    const typed = (type: string, key: keyof Head, more: Record<string, string> = {}): HTMLElement =>
      el("input", { type, name: key, value: this.head[key], ...more, oninput: (ev: Event) => {
        this.head[key] = (ev.target as HTMLInputElement).value;
        this.touched();
      } });
    const heads = ["description", "quantity", "unit", "unitPrice", "priceIncludesTax", "account", "amount"];
    this.saveButton.textContent = this.text("save");
    this.issueButton.textContent = this.text("issue");
    this.issueButton.onclick = () => void this.issue();
    this.issueButton.hidden = !this.context?.id;
    this.form.replaceChildren(
        field("customer", typed("text", "customer", { list: names, required: "", size: "40", autocomplete: "off" })),
        ...(this.truncated ? [el("div", null, this.text("truncated"))] : []),
        el("datalist", { id: names }, ...[...this.customers.keys()].sort((x, y) => x.localeCompare(y)).map((n) => el("option", { value: n }))),
        ...HEAD.map(([k, type]) => field(k, typed(type, k, k === "subject" ? { size: "40" } : {}))),
        el("table", null, el("thead", null, el("tr", null, ...heads.map((h) => el("th", { scope: "col" }, this.text(h))), el("th"))), this.body),
        el("button", { type: "button", onclick: () => { this.rows.push(emptyRow(this.rows.at(-1)?.account ?? this.first())); this.touched(); this.drawRows(true); } }, this.text("add")),
        this.totals, this.saveButton, " ", this.issueButton);
    this.replaceChildren(
      el("form", { onsubmit: (ev: Event) => { ev.preventDefault(); void this.save(); } },
        this.form, this.status));
    this.drawRows();
    this.buttons();
  }

  private drawRows(focus = false): void {
    this.body.replaceChildren(...this.rows.map((row, i) => {
      const input = (key: "description" | "quantity" | "unit" | "unitPrice", size: string): HTMLElement =>
        el("td", null, el("input", { type: "text", value: row[key], size, "aria-label": `${this.text(key)} ${i + 1}`,
          ...(key === "quantity" || key === "unitPrice" ? { inputmode: "decimal" } : {}),
          oninput: (ev: Event) => {
            const box = ev.target as HTMLInputElement;
            row[key] = box.value;
            if (key === "quantity" || key === "unitPrice") box.setAttribute("aria-invalid", String(box.value !== "" && decimal(box.value, this.lang) === null));
            this.touched();
          } }));
      const tick = el("input", { type: "checkbox", "aria-label": `${this.text("priceIncludesTax")} ${i + 1}`, onchange: (ev: Event) => {
        row.priceIncludesTax = (ev.target as HTMLInputElement).checked;
        this.touched();
      } }) as HTMLInputElement;
      tick.checked = row.priceIncludesTax;
      const account = el("select", { "aria-label": `${this.text("account")} ${i + 1}`, onchange: (ev: Event) => {
        row.account = (ev.target as HTMLSelectElement).value;
        this.touched();
      } }, el("option", { value: "" }, "…"), ...this.accounts.map((a) => el("option", { value: a.id }, a.label))) as HTMLSelectElement;
      account.value = row.account;
      return el("tr", null, input("description", "34"), input("quantity", "6"), input("unit", "6"), input("unitPrice", "10"),
        el("td", null, tick), el("td", null, account), el("td", { "data-amount": "", style: "text-align: right" }),
        el("td", null, el("button", { type: "button", "aria-label": `${this.text("remove")} ${i + 1}`, title: this.text("remove"), onclick: () => {
          this.rows.splice(i, 1);
          this.touched();
          this.drawRows();
        } }, "×")));
    }));
    if (focus) this.body.querySelector<HTMLInputElement>("tr:last-child input")?.focus();
  }

  private buttons(): void {
    this.form.toggleAttribute("disabled", this.busy);
    this.saveButton.toggleAttribute("disabled", this.busy || (!this.dirty && !!this.context?.id));
    this.issueButton.toggleAttribute("disabled", this.busy || this.dirty);
    this.issueButton.title = this.dirty ? this.text("saveFirst") : "";
  }

  private touched(): void {
    this.dirty = true;
    this.newKey(); // another content is another request
    this.status.replaceChildren();
    this.buttons();
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.count(), 300);
  }

  /** Asks the server what the positions add up to. */
  private count(): void {
    const mine = ++this.seq;
    const counted = this.rows.filter((r) => countable(r, this.lang));
    const cells = (amounts: Map<Row, string>): void => {
      this.body.querySelectorAll("[data-amount]").forEach((td, i) => {
        const row = this.rows[i];
        td.textContent = (row && amounts.get(row)) ?? "";
      });
    };
    if (counted.length === 0) {
      cells(new Map());
      this.totals.replaceChildren();
      return;
    }
    this.post("preview", { lines: lines(counted, this.lang) }).then((answer) => {
      if (mine !== this.seq) return;
      const s = answer as unknown as Sums;
      const eur = (v: string): string => `${shown(v, this.lang, 2)} ${this.currency}`;
      cells(new Map(counted.map((r, i) => [r, shown(s.amounts[i], this.lang, 2)])));
      this.totals.replaceChildren(
        el("div", null, `${this.text("net")}: ${eur(s.net)}`),
        ...s.taxes.map((x) => el("div", null, `${this.text("tax")} ${shown(x.rate, this.lang)} %: ${eur(x.tax)}`)),
        el("div", null, el("strong", null, `${this.text("total")}: ${eur(s.total)}`)));
    }, (e: unknown) => {
      if (mine !== this.seq) return;
      cells(new Map());
      const err = e as { description?: string; params?: Record<string, unknown> };
      // the server counts the rows it got, the person those on the screen
      const row = counted[Number(err.params?.position) - 1];
      this.totals.replaceChildren(el("div", null, (row ? `${this.rows.indexOf(row) + 1}: ` : "") + (err.description ?? String(e))));
    });
  }

  private async save(): Promise<void> {
    if (this.busy) return;
    const customer = this.customers.get(this.head.customer);
    if (!customer) {
      this.status.replaceChildren(el("div", null, this.text("noCustomer")));
      return;
    }
    const id = this.context?.id;
    this.busy = true;
    this.buttons();
    this.status.replaceChildren();
    try {
      const { customer: _name, ...head } = this.head;
      const done = await this.post("writeDraft", {
        ...(id ? { id, version: this.version } : {}), ...head, customer, lines: lines(this.rows.filter((r) => !blank(r)), this.lang),
      }, this.key);
      this.newKey();
      if (id) {
        // `dirty` ends with what was read: if that fails, nothing can be issued
        await this.read(id);
        this.busy = false;
        this.draw();
        this.count();
        this.status.replaceChildren(el("div", null, this.text("saved")));
        this.changed();
      } else {
        this.busy = false;
        this.dirty = false;
        // ready for the next one; the draft just written is one click away
        this.head = { ...this.head, customer: "", subject: "", orderReference: "" };
        this.rows = [emptyRow(this.first())];
        this.draw();
        this.count();
        this.status.replaceChildren(el("div", null, `${this.text("saved")} `, el("a", { href: `#a=invoicing:drafts&n=o:${str(done.id)}` }, this.text("open"))));
      }
    } catch (e) {
      this.busy = false;
      this.buttons();
      this.problem(e);
    }
  }

  private async issue(): Promise<void> {
    if (this.busy || this.dirty || !confirm(this.t("invoicing-confirm-issue"))) return;
    this.busy = true;
    this.buttons();
    try {
      const done = await this.post("issue", { id: this.context?.id, version: this.version }, this.key);
      this.replaceChildren(el("p", { role: "status" }, `${this.text("issued")} ${str(done.number)}`));
      this.changed();
    } catch (e) {
      this.busy = false;
      this.newKey();
      this.buttons();
      this.problem(e);
    }
  }
}
