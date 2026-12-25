import { I3cmElement, el } from "@i3cm/ui";
import { parseFields, readFields } from "./fields.ts";

/**
 * `<invoicing-form op="decide" text="wait" fixed='{"answer": "wait"}' fields="until:date note:text">`:
 * a button that opens a small form and runs an operation of this module on the object shown.
 * `needs` and `without` name attributes of the view that all have to be filled or empty for the button
 * to be offered. `fixed` are parameters nobody types. Texts: `invoicing-form-<text>` for the button and
 * `invoicing-field-<name>` for the inputs (`text` is `op` if left out).
 */
export class FormElement extends I3cmElement {
  private shown = false;

  override update(): void {
    // the frame sets its properties again on a change of theme: what was typed stays
    if (!this.api || this.shown) return;
    this.shown = true;
    const filled = (name: string): boolean => !["", null, undefined].includes(this.context?.attrs[name] as string | null | undefined);
    const names = (attribute: string): string[] => (this.getAttribute(attribute) ?? "").split(/\s+/).filter(Boolean);
    if (!names("needs").every(filled) || names("without").some(filled)) return;
    this.closed();
  }

  private closed(done = false): void {
    const note = done ? [el("span", { role: "status" }, ` ${this.t("invoicing-form-done")}`)] : [];
    this.replaceChildren(el("fluent-button", { size: "small", appearance: "outline", onclick: () => this.opened() }, this.label()), ...note);
  }

  /** The view is read again only after this was seen: it would be gone at once. */
  private told(): void {
    const seen = el("button", { type: "button", onclick: () => this.changed() }, this.t("invoicing-form-seen"));
    this.replaceChildren(el("p", { role: "status" }, this.t("invoicing-form-send")), seen);
    seen.focus();
  }

  private label(): string {
    return this.t(`invoicing-form-${this.getAttribute("text") ?? this.getAttribute("op")}`);
  }

  private opened(): void {
    // the same key until the form is closed: a second click never runs the operation twice
    const key = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");
    const fields = parseFields(this.getAttribute("fields"));
    const inputs = new Map<string, HTMLInputElement>();
    const rows = fields.map((f) => {
      const input = el("input", { type: f.kind === "check" ? "checkbox" : f.kind, name: f.name, ...(f.kind === "number" ? { min: "1", step: "1" } : {}) }) as HTMLInputElement;
      if (f.kind === "check") input.checked = true;
      else input.required = !f.optional;
      // a block that ends before today is refused
      if (f.name === "until") input.min = new Date().toLocaleDateString("sv-SE");
      inputs.set(f.name, input);
      return el("div", null, el("label", null, `${this.t(`invoicing-field-${f.text}`)} `, input));
    });
    const status = el("p", { role: "alert" });
    const run = async (ev: Event): Promise<void> => {
      ev.preventDefault();
      const { params, missing } = readFields(fields, Object.fromEntries([...inputs].map(([k, i]) => [k, i.type === "checkbox" ? String(i.checked) : i.value])));
      if (missing.length > 0) {
        status.textContent = this.t("invoicing-form-missing");
        return;
      }
      send.setAttribute("disabled", "");
      status.textContent = "";
      try {
        const fixed = JSON.parse(this.getAttribute("fixed") ?? "{}") as Record<string, unknown>;
        const answer = await this.api(`/v1/modules/${this.getAttribute("module") ?? "invoicing"}/ops/${this.getAttribute("op")}`, {
          method: "POST",
          headers: { "Content-Type": "application/json", "Idempotency-Key": key },
          body: JSON.stringify({ ...(this.context?.id ? { id: this.context.id } : {}), ...fixed, ...params }),
        });
        // a cancellation of an invoice that went out has to go out as well
        const { send: letter } = (await answer.json()) as { send?: boolean };
        if (letter === true) return this.told();
        this.closed(true);
        this.changed();
      } catch (e) {
        const err = e as { description?: string | null; hint?: string | null; message?: string };
        status.replaceChildren(el("div", null, err.description ?? err.message ?? String(e)), ...(err.hint ? [el("div", null, err.hint)] : []));
        send.removeAttribute("disabled");
      }
    };
    const send = el("button", { type: "submit" }, this.label());
    const back = el("button", { type: "button", onclick: () => this.closed() }, this.t("invoicing-form-cancel"));
    this.replaceChildren(el("form", { onsubmit: run }, ...rows, send, " ", back, status));
    [...inputs.values()][0]?.focus();
  }
}
