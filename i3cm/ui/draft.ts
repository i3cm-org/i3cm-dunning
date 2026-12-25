/** The data behind the invoice editor (no browser): what is typed, and the parameters it makes. */
export interface Row { id?: string; description: string; quantity: string; unit: string; unitPrice: string; priceIncludesTax: boolean; account: string }
export interface Head { customer: string; subject: string; serviceStart: string; serviceEnd: string; date: string; dueDate: string; orderReference: string }

/** A number as typed, with a comma or a point; null if it is none. `1.234,50` and `1,234.50` are
 *  read by their last mark, a single mark is the decimal one. Only `1.500` in German and `1,500` in
 *  English could mean both, so they are refused. */
export function decimal(typed: string, lang = ""): string | null {
  if (new RegExp(lang.startsWith("de") ? "^-?[1-9]\\d{0,2}\\.\\d{3}$" : lang ? "^-?[1-9]\\d{0,2},\\d{3}$" : "$^").test(typed.trim())) return null;
  const s = typed.replace(/[\s'’]/g, "");
  const last = Math.max(s.lastIndexOf(","), s.lastIndexOf("."));
  const both = s.includes(",") && s.includes(".");
  const plain = last < 0 ? s : (both ? s.slice(0, last).replace(/[.,]/g, "") : s.slice(0, last)) + "." + s.slice(last + 1);
  return /^-?\d+(\.\d{1,6})?$/.test(plain) ? plain : null;
}

/** A number of the server as the person writes it: at least two decimals for prices. */
export function shown(value: unknown, lang: string, places = 0): string {
  if (typeof value !== "string" && typeof value !== "number") return "";
  const [whole = "0", part = ""] = String(value).split(".");
  const rest = part.replace(/0+$/, "").padEnd(places, "0");
  return rest ? `${whole}${lang.startsWith("de") ? "," : "."}${rest}` : whole;
}

export const emptyRow = (account = ""): Row => ({ description: "", quantity: "1", unit: "", unitPrice: "", priceIncludesTax: false, account });

/** Nothing typed yet: such a row is neither counted nor saved. */
export const blank = (r: Row): boolean => !r.id && !r.description.trim() && !r.unitPrice.trim() && !r.unit.trim() && ["", "1"].includes(r.quantity.trim());

/** The row can be counted. */
export const countable = (r: Row, lang = ""): boolean => decimal(r.quantity, lang) !== null && decimal(r.unitPrice, lang) !== null && r.account !== "";

/** Rows as the operations take them; a number that is none goes as `?`, so the server names the position. */
export function lines(rows: Row[], lang = ""): Array<Record<string, unknown>> {
  return rows.map((r) => ({
    ...(r.id ? { id: r.id } : {}),
    description: r.description.trim(), quantity: decimal(r.quantity, lang) ?? "?", unit: r.unit.trim(),
    unitPrice: decimal(r.unitPrice, lang) ?? "?", priceIncludesTax: r.priceIncludesTax, account: r.account,
  }));
}

/** How the list of customers names one: the name on invoices, then what tells two of them apart. */
export function customerLabel(debtor: Record<string, unknown>, person: Record<string, unknown>, company: Record<string, unknown>): string {
  const all = (of: Record<string, unknown>, keys: string[], by: string): string =>
    keys.map((k) => of[k]).filter((v) => typeof v === "string" && v !== "").join(by);
  const name = all(debtor, ["name"], "") || all(company, ["name"], "") || all(person, ["firstName", "lastName"], " ");
  const about = all(debtor, ["number", "street", "city"], ", ");
  return name && about ? `${name} (${about})` : name || about;
}
