import type { ProfileDef, FilterDef, OperationDef, HookDef, CarrierDef, ScheduleDef, PageDef } from "@i3cm/lib";

export const module = { name: "invoicing", requires: ["base", "accounting", "tasks", "dms", "tpl"], version: "0.1.0", minKernel: "0.13.0-beta.1" };
export const color = { start: 12 };
export const rooms: string[] = ["invoicing"];
export const profiles: ProfileDef[] = [
  /** Reads invoices, reminders and the state of dunning. */
  { name: "reader", assign: "person", rights: [
    { sign: "+", art: ["read"], types: ["invoicing:Invoice", "invoicing:Line", "invoicing:Reminder", "invoicing:InstalmentPlan", "invoicing:Instalment", "invoicing:CustomerGroup", "invoicing:Stage", "invoicing:Paper", "invoicing:LetterHeld", "invoicing:LetterMail", "dms:Document"], room: "invoicing" },
    { sign: "+", art: ["read"], types: ["invoicing:Billing", "invoicing:NextReminder", "invoicing:Dispatching", "invoicing:Settle", "invoicing:DecisionDue", "invoicing:Outside", "invoicing:DunningBlock"], room: "accounting" } ] },
  /** Writes drafts of invoices. */
  { name: "author", assign: "person", includes: ["invoicing:reader"], rights: [
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["invoicing:Invoice", "invoicing:Line"], room: "invoicing" },
    { sign: "+", art: ["read"], types: ["accounting:Account"], room: "accounting" },
    { sign: "+", art: ["read"], types: ["base:Person", "base:Company", "accounting:Debtor", "invoicing:Customer"], room: "root" } ] },
  /** Issues invoices as well. `freeze` says so; a hook lets only the module itself freeze one. */
  { name: "issuer", assign: "person", includes: ["invoicing:author"], rights: [
    { sign: "+", art: ["freeze"], types: ["invoicing:Invoice"], room: "invoicing" } ] },
  /** Looks after dunning: blocks, instalments, older claims, what went out. Whoever may create an
   *  `InstalmentPlan` may run the operations for this; a hook lets only the module itself write one. */
  { name: "clerk", assign: "person", includes: ["invoicing:issuer"], rights: [
    { sign: "+", art: ["read"], types: ["accounting:OpenItem"], room: "accounting" },
    { sign: "+", art: ["create"], types: ["invoicing:InstalmentPlan"], room: "invoicing" },
    { sign: "+", art: ["delete"], types: ["invoicing:LetterHeld"], room: "invoicing" },
    // no delete: from kernel 0.13.0-beta.1 on it would cover the whole person or company
    { sign: "+", art: ["read", "write", "create"], types: ["invoicing:DunningBlock"], room: "root" },
    { sign: "+", art: ["read", "write", "create"], types: ["invoicing:Customer"], room: "root" } ] },
  /** Settings, customer groups and stages. */
  { name: "admin", assign: "person", includes: ["invoicing:reader"], rights: [
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["invoicing:CustomerGroup", "invoicing:Stage", "invoicing:TaxAccount"], room: "invoicing" },
    { sign: "+", art: ["read", "write", "create"], types: ["invoicing:Config", "base:ModuleConfig"], room: "invoicing" },
    { sign: "+", art: ["read"], types: ["accounting:Account"], room: "accounting" } ] },
  /** Only for the module's own account: books issued invoices and reminder fees, keeps the state
   *  of dunning and writes reminders. */
  { name: "keeper", assign: "account",
    selfService: "the module's account books issued invoices and reminder fees, writes reminders, asks for the documents of letters, hands them to the module mail, brings its templates and keeps the state of dunning at open items",
    rights: [
    { sign: "+", art: ["read", "write", "create"], types: ["invoicing:Invoice", "invoicing:Line", "invoicing:Reminder", "invoicing:InstalmentPlan", "invoicing:Instalment", "invoicing:CustomerGroup", "invoicing:Stage", "invoicing:Counter", "invoicing:Config", "base:ModuleConfig"], room: "invoicing" },
    { sign: "+", art: ["read"], types: ["invoicing:TaxAccount", "tasks:Open"], room: "invoicing" },
    { sign: "+", art: ["read", "create"], types: ["dms:Document", "invoicing:Paper"], room: "invoicing" },
    { sign: "+", art: ["create"], types: ["tpl:Rendering"], room: "invoicing" },
    { sign: "+", art: ["read", "write", "create"], types: ["invoicing:LetterHeld"], room: "invoicing" },
    { sign: "+", art: ["read", "write", "create"], types: ["invoicing:LetterMail"], room: "invoicing" },
    { sign: "+", art: ["read"], types: ["tpl:Generated"], room: "invoicing" },
    { sign: "+", art: ["read", "write", "create"], types: ["tpl:Template", "tpl:Edition"], room: "tpl" },
    { sign: "+", art: ["read"], types: ["tpl:Asset", "tpl:Retired"], room: "tpl" },
    { sign: "+", art: ["read"], types: ["base:Room"], room: "root" },
    { sign: "+", art: ["freeze"], types: ["invoicing:Invoice"], room: "invoicing" },
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["invoicing:Billing", "invoicing:NextReminder", "invoicing:Dispatching", "invoicing:Settle", "invoicing:DecisionDue", "invoicing:Outside", "invoicing:DunningBlock"], room: "accounting" },
    { sign: "+", art: ["read"], types: ["accounting:OpenItem", "accounting:Clearing", "accounting:Account", "accounting:FiscalYear", "accounting:Issuer", "accounting:PaymentsBooked", "base:ModuleConfig", "tasks:Open"], room: "accounting" },
    { sign: "+", art: ["read", "write", "create"], types: ["accounting:JournalEntry", "accounting:JournalLine"], room: "accounting" },
    { sign: "+", art: ["read"], types: ["base:Person", "base:Company", "base:Carrier", "accounting:Debtor", "invoicing:Customer", "invoicing:DunningBlock"], room: "root" } ] },
];
export const carriers: CarrierDef[] = [ { name: "system", profiles: ["keeper"] } ];
export const filters: Record<string, FilterDef> = {
  draft: { type: "invoicing:Invoice", where: "status = 'draft'" },
  issued: { type: "invoicing:Invoice", where: "status = 'issued'" },
  /** Reminders that still have to go out. */
  toSend: { type: "invoicing:Reminder", where: "sentOn.empty() and withdrawnBecause.empty()" },
  /** Invoices that still have to go out; a cancelled one does not. */
  unsent: { type: "invoicing:Billing", where: "sentOn.empty() and (reversed.empty() or reversed = false)" },
  held: { type: "invoicing:NextReminder", where: "heldBecause.exists()" },
  feesToReverse: { type: "invoicing:Reminder", where: "feeToReverse = true" },
  /** Letters without a document that are not put off either. */
  invoiceUnwritten: { type: "invoicing:Invoice", where: "status = 'issued' and papers.empty() and letterHolds.empty()" },
  reminderUnwritten: { type: "invoicing:Reminder", where: "sentOn.empty() and withdrawnBecause.empty() and papers.empty() and letterHolds.empty()" },
  /** Letters that cannot be written now. */
  lettersHeld: { type: "invoicing:LetterHeld", where: "heldOn.exists()" },
  /** Finished documents that are to go out by mail; on the document, where `tpl` marks it as made. */
  toMail: { type: "dms:Document", where: "byMail = true and generatedAt.exists() and mails.empty()" },
  /** Letters somebody has to look after: not sent, bounced, or to be posted. A reminder withdrawn since is none. */
  mailTrouble: { type: "invoicing:LetterMail", where: "(mailState = 'failed' or mailState = 'returned' or mailState = 'byHand') and mailedPaper.paperReminder.withdrawnBecause.empty()" },
  running: { type: "invoicing:InstalmentPlan", where: "endedOn.empty()" },
};
export const operations: OperationDef[] = [
  { name: "issue", impersonates: ["system"] },
  /* finalizes entries of `accounting` with the rights of the caller */
  { name: "issueWaiting", impersonates: ["system"] },
  /* needs `catalog`; `issue` hands goods to `stock` if that is active */
  { name: "addArticle" },
  /* needs `accounting` 0.8.0; `stock` drops the goods not handed out yet */
  { name: "cancel", impersonates: ["system"] },
  { name: "copyAsDraft" },
  { name: "writeDraft" },
  { name: "preview", dataSource: true },
  { name: "markSent", impersonates: ["system"] },
  { name: "markReturned", impersonates: ["system"] },
  { name: "withdrawReminder", impersonates: ["system"] },
  { name: "takeOver", impersonates: ["system"] },
  { name: "agreeInstalments", impersonates: ["system"] },
  { name: "endInstalments", impersonates: ["system"] },
  { name: "decide", impersonates: ["system"] },
  { name: "resume", impersonates: ["system"] },
  { name: "dunningState", impersonates: ["system"], dataSource: true },
  { name: "remind", impersonates: ["system"] },
  { name: "settle", impersonates: ["system"] },
  { name: "letters", impersonates: ["system"] },
  /* needs `mail` and its profile `sender` for the module's account at the room of the mailbox */
  { name: "dispatch", impersonates: ["system"] },
  { name: "sendAgain", impersonates: ["system"] },
  { name: "reverseFees", impersonates: ["system"] },
  { name: "guardInvoice", impersonates: ["system"], hookOnly: true },
  { name: "guardPlan", impersonates: ["system"], hookOnly: true },
  { name: "guardKept", impersonates: ["system"], hookOnly: true },
  { name: "itemOpened", impersonates: ["system"], hookOnly: true },
  { name: "itemSettled", impersonates: ["system"], hookOnly: true },
  { name: "setup", hookOnly: true },
];
export const hooks: HookDef[] = [
  { type: "invoicing:Invoice", on: "create", phase: "before", op: "guardInvoice" },
  { type: "invoicing:Invoice", on: "update", phase: "before", op: "guardInvoice" },
  { type: "invoicing:Invoice", on: "delete", phase: "before", op: "guardInvoice" },
  { type: "invoicing:Invoice", on: "freeze", phase: "before", op: "guardInvoice" },
  { type: "invoicing:Invoice", on: "link", end: "entry", phase: "before", op: "guardInvoice" },
  { type: "invoicing:Invoice", on: "link", end: "issuedBy", phase: "before", op: "guardInvoice" },
  { type: "invoicing:Invoice", on: "link", end: "reverses", phase: "before", op: "guardInvoice" },
  { type: "invoicing:Reminder", on: "delete", phase: "before", op: "guardKept" },
  { type: "invoicing:Counter", on: "delete", phase: "before", op: "guardKept" },
  { type: "invoicing:LetterMail", on: "delete", phase: "before", op: "guardKept" },
  { type: "invoicing:InstalmentPlan", on: "create", phase: "before", op: "guardPlan" },
  { filter: "@accounting:unpaid", on: "enter", op: "itemOpened" },
  { filter: "@accounting:unpaid", on: "leave", op: "itemSettled" },
  { on: "activate", op: "setup" },
  { on: "upgrade", op: "setup" },
];
/** Each run takes a portion; what is left waits for the next one. */
export const schedules: ScheduleDef[] = [
  { op: "remind", rrule: "FREQ=MINUTELY;INTERVAL=5" },
  { op: "letters", rrule: "FREQ=MINUTELY" },
  { op: "dispatch", rrule: "FREQ=MINUTELY" },
  { op: "settle", rrule: "FREQ=MINUTELY;INTERVAL=2" },
  { op: "reverseFees", rrule: "FREQ=MINUTELY;INTERVAL=5" },
];
/** `main`: a new invoice. `waiting`: invoices for entries prepared by other modules. `payments`: confirm in `accounting` that the payments are booked. */
export const pages: PageDef[] = [
  { name: "main", level: "work", title: "New invoice", titleKey: "invoicing-page-entry", icon: "entry.svg", requires: { profiles: ["author"] } },
  { name: "waiting", level: "work", title: "Waiting for an invoice", titleKey: "invoicing-page-waiting", icon: "waiting.svg", requires: { profiles: ["issuer"] } },
  { name: "payments", level: "work", title: "Payments booked", titleKey: "invoicing-page-payments", icon: "payments.svg", requires: { profiles: ["accounting:clerk"] } },
];
