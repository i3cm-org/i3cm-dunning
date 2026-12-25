import { aspect } from "@i3cm/lib";

const invoiceAttributes = { number: "number", date: "date", dueDate: "dueDate", subject: "subject", status: "status", total: "total" };
const invoiceNode = {
  attributes: invoiceAttributes,
  tabs: { lines: { path: "lines", columns: { position: "position", description: "description", quantity: "quantity", unit: "unit", unitPrice: "unitPrice", priceIncludesTax: "priceIncludesTax" } } },
};
/** An issued invoice also says what cancelled it, a cancellation what it takes back. */
const issuedNode = { ...invoiceNode, attributes: { ...invoiceAttributes, kind: "kind", reversedBy: "reversedBy.number", reverses: "reverses.number", cancelReason: "cancelReason" } };
const invoiceIcons = { "invoicing:Invoice": "invoice.svg", "invoicing:Line": "line.svg" };

/** Drafts not issued yet. */
export const drafts = aspect("drafts", {
  entry: { type: "invoicing:Invoice", where: "@draft" },
  icons: invoiceIcons,
  nodes: { "invoicing:Invoice": invoiceNode },
});

/** Issued invoices, by month. */
export const invoices = aspect("invoices", {
  entry: { type: "invoicing:Invoice", groupBy: ["date.toString().substring(0, 7)"], where: "@issued" },
  icons: invoiceIcons,
  nodes: { "invoicing:Invoice": issuedNode },
});

const reminderNode = {
  attributes: { number: "number", stage: "stage", openAmount: "openAmount", fee: "fee", createdOn: "createdOn", sentOn: "sentOn", withdrawnBecause: "withdrawnBecause", item: "item._id" },
};

/** What a claim shows in every view of work marks. */
const claim = { number: "billedInvoice.number", buyer: "billedInvoice.buyerText", externalNumber: "externalNumber", dueDate: "dueDate", openAmount: "openAmount" };

/** Invoices that have to go out. */
export const unsent = aspect("unsent", {
  entry: { type: "invoicing:Billing", groupBy: ["dueDate.toString().substring(0, 7)"], where: "@unsent", groupTabs: [{ claims: { columns: claim } }] },
  icons: { "invoicing:Billing": "billing.svg" },
  nodes: { "invoicing:Billing": { attributes: claim } },
});

/** Reminders that have to go out. */
export const toSend = aspect("toSend", {
  entry: { type: "invoicing:Reminder", where: "@toSend" },
  icons: { "invoicing:Reminder": "reminder.svg" },
  nodes: { "invoicing:Reminder": reminderNode },
});

/** All reminders, by month. */
export const reminders = aspect("reminders", {
  entry: { type: "invoicing:Reminder", groupBy: ["createdOn.toString().substring(0, 7)"] },
  icons: { "invoicing:Reminder": "reminder.svg" },
  nodes: { "invoicing:Reminder": reminderNode },
});

/** What the schedule reminds next, by day. */
export const upcoming = aspect("upcoming", {
  entry: { type: "invoicing:NextReminder", groupBy: ["remindOn"], groupTabs: [{ claims: { columns: { ...claim, nextStage: "nextStage", heldBecause: "heldBecause" } } }] },
  icons: { "invoicing:NextReminder": "reminder.svg" },
  nodes: { "invoicing:NextReminder": { attributes: { ...claim, remindOn: "remindOn", nextStage: "nextStage", heldBecause: "heldBecause" } } },
});

/** Claims where somebody has to decide. */
export const decisions = aspect("decisions", {
  entry: { type: "invoicing:DecisionDue" },
  icons: { "invoicing:DecisionDue": "decision.svg" },
  nodes: { "invoicing:DecisionDue": { attributes: { ...claim, decisionSince: "decisionSince" } } },
});

/** Letters that did not go out by mail, came back, or have to be posted. */
export const mailings = aspect("mailings", {
  entry: { type: "invoicing:LetterMail", where: "@mailTrouble" },
  icons: { "invoicing:LetterMail": "dispatch.svg" },
  nodes: { "invoicing:LetterMail": { attributes: { invoice: "mailedPaper.paperInvoice.number", reminder: "mailedPaper.paperReminder.number", mailState: "mailState", mailProblem: "mailProblem", mailedTo: "mailedTo", handedOn: "handedOn" } } },
});

/** Instalment plans still running. */
export const plans = aspect("plans", {
  entry: { type: "invoicing:InstalmentPlan", where: "@running" },
  icons: { "invoicing:InstalmentPlan": "plan.svg", "invoicing:Instalment": "plan.svg" },
  nodes: { "invoicing:InstalmentPlan": {
    attributes: { agreedOn: "agreedOn", agreedAmount: "agreedAmount", item: "planItem._id" },
    tabs: { instalments: { path: "instalments", columns: { due: "due", amount: "amount" } } },
  } },
});

/** Customer groups with their reminder stages. */
export const groups = aspect("groups", {
  entry: { type: "invoicing:CustomerGroup" },
  icons: { "invoicing:CustomerGroup": "group.svg", "invoicing:Stage": "stage.svg" },
  nodes: { "invoicing:CustomerGroup": {
    attributes: { name: "name", paymentDays: "paymentDays", way: "way", decideAfterDays: "decideAfterDays", instalmentGraceDays: "instalmentGraceDays" },
    tabs: { stages: { path: "stages", columns: { level: "level", afterDays: "afterDays", fee: "fee" } } },
  } },
});
