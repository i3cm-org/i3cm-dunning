import { I3cmElement, el } from "@i3cm/ui";

/** `<invoicing-state>`: whose claim it is and where its dunning stands, for the open item shown or the
 *  one its attribute `item` names. */
export class StateElement extends I3cmElement {
  private seq = 0;

  override update(): void {
    const item = this.context?.attrs.item;
    const id = typeof item === "string" ? item : this.context?.id;
    if (!this.api || !id) return;
    void this.show(id);
  }

  private async show(id: string): Promise<void> {
    const mine = ++this.seq;
    let rows: Array<Node>;
    try {
      const answer = await this.api("/v1/modules/invoicing/ops/dunningState", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ id }),
      });
      const s = (await answer.json()) as Record<string, unknown>;
      const text = (key: string, value: unknown): Node[] =>
        value === null || value === undefined || value === "" ? [] : [el("div", null, `${this.t(`invoicing-state-${key}`)}: ${String(value)}`)];
      rows = [
        ...text("debtor", s.debtor),
        ...text("number", s.number),
        ...text("state", s.state ? this.t(`invoicing-state-is-${String(s.state)}`) : null),
        ...text("why", s.why && s.why !== s.state && s.why !== "letterOnItsWay" ? this.t(`invoicing-state-why-${String(s.why)}`) : null),
      ];
    } catch (e) {
      const err = e as { status?: number; description?: string | null; message?: string };
      // who may not read the open item simply does not see this
      if (mine === this.seq && (err.status === 403 || err.status === 404)) return this.replaceChildren();
      rows = [el("p", { role: "alert" }, err.description ?? err.message ?? String(e))];
    }
    if (mine === this.seq) this.replaceChildren(...rows);
  }
}
