/** One input of a form: `name:kind:text`, with `?` after the name if it may stay empty; `text` names
 *  the label and is the name if left out. A `check` is a tick that is set at first. */
export interface Field {
  name: string;
  kind: "text" | "date" | "number" | "check";
  optional: boolean;
  text: string;
}

/** Reads the attribute `fields`, for example `until:date note?:text`. */
export function parseFields(spec: string | null): Field[] {
  return (spec ?? "").split(/\s+/).filter(Boolean).map((part) => {
    const [head = "", kind = "text", text] = part.split(":");
    const optional = head.endsWith("?");
    const name = optional ? head.slice(0, -1) : head;
    return {
      name,
      kind: kind === "date" || kind === "number" || kind === "check" ? kind : "text",
      optional,
      text: text ?? name,
    };
  });
}

/** The parameters of the operation from what was typed; `missing` names required inputs left empty. */
export function readFields(fields: Field[], raw: Record<string, string>): { params: Record<string, unknown>; missing: string[] } {
  const params: Record<string, unknown> = {};
  const missing: string[] = [];
  for (const f of fields) {
    if (f.kind === "check") {
      params[f.name] = raw[f.name] === "true";
      continue;
    }
    const v = (raw[f.name] ?? "").trim();
    if (v === "") {
      if (!f.optional) missing.push(f.name);
    } else params[f.name] = f.kind === "number" ? Number(v) : v;
  }
  return { params, missing };
}
