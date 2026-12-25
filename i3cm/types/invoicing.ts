import { ns, defaultView, partOf, indexed, searchable, unique, identifying, requires, requiresAll, iconWeight, noClone, notClonable, Ref, Enum, LocalDate, Money, Int, Decimal, Text } from "@i3cm/lib";
import { Carrier, Company, ModuleConfig, Person } from "@i3cm/base";
import { Account, Debtor, JournalEntry, OpenItem } from "@i3cm/accounting";
import { Document } from "@i3cm/dms";

/**
 * The document of a letter: an invoice, a cancellation or a reminder. The module attaches it when it
 * asks `tpl` for the document; each letter is made once and is then shown, sent and printed from it.
 */
@ns("invoicing") @requires(Document) @defaultView({ icon: "invoice.svg" }) @iconWeight(20) @noClone
export class Paper {
  @indexed letterKind!: Enum<"invoice" | "cancellation" | "reminder">;
  paperInvoice?: Ref<Invoice, "papers">;
  paperReminder?: Ref<Reminder, "papers">;
  /** Made while a mailbox was set: it goes out by mail, unless the customer gets letters. */
  @indexed byMail?: boolean;
}

/**
 * The way of a letter by mail, as the module `mail` tells it. Written only by the module.
 * `queued`: handed over. `sent`: the mail server took it. `failed`: it did not go out. `returned`:
 * it bounced. `byHand`: somebody has to print and post it. `posted`: somebody did. `again`: a clerk
 * wants it sent again. `dropped`: it need not go out.
 */
@ns("invoicing") @defaultView({ icon: "dispatch.svg", views: ["invoicing:mailings"] }) @iconWeight(20) @notClonable
export class LetterMail {
  @indexed mailState!: Enum<"queued" | "sent" | "failed" | "returned" | "byHand" | "posted" | "again" | "dropped">;
  /** Why it failed or is not sent: `noAddress`, `letter`, `withdrawn`, … or the error of `mail`. */
  mailProblem?: string;
  @indexed handedOn!: LocalDate;
  mailedTo?: string;
  /** Id of the `mail:Mail`. */
  @indexed mail?: string;
  /** Counts up when it is sent again. */
  round!: Int;
  /** The day the module last looked for a bounce, and the last day it does. */
  @indexed checkedOn?: LocalDate;
  @indexed watchUntil?: LocalDate;
  mailedPaper!: Ref<Paper, "mails">;
}

/** A letter that cannot be written now, and why. The module tries again the next day. Once the letter is
 *  written the note stays, without its day and its letter. */
@ns("invoicing") @defaultView({ icon: "block.svg" }) @iconWeight(20) @notClonable
export class LetterHeld {
  heldReason!: string;
  @indexed heldOn?: LocalDate;
  heldInvoice?: Ref<Invoice, "letterHolds">;
  heldReminder?: Ref<Reminder, "letterHolds">;
}

/**
 * An invoice with its positions. A draft is changed freely; the operation `issue` gives it its
 * number, books it in `accounting` and freezes it. The number, the amounts and the booking are
 * written only by the module.
 */
@ns("invoicing") @defaultView({ icon: "invoice.svg", views: ["invoicing:invoices"] }) @iconWeight(60)
export class Invoice {
  @indexed kind!: Enum<"invoice" | "cancellation">;
  @indexed status!: Enum<"draft" | "issued">;
  /** Given on issue; also the document number of the journal entry. */
  @unique @identifying @indexed @searchable number?: string;
  /** Invoice date; the day of issue if empty. */
  @indexed date?: LocalDate;
  /** Due date; from the payment period of the customer group if empty. */
  @indexed dueDate?: LocalDate;
  serviceStart?: LocalDate;
  serviceEnd?: LocalDate;
  /** The customer's order number or reference. */
  @searchable orderReference?: string;
  @searchable subject?: string;
  intro?: Text<"MD">;
  closing?: Text<"MD">;
  /** ISO 4217 code; EUR if empty. */
  currency?: string;
  /** The goods were handed out already: `stock` takes them out on issue. Otherwise it notes them as
   *  still to be handed out. */
  handedOver?: boolean;
  /** Id of the `stock:Location` they were taken from. */
  handedOverFrom?: string;
  /** Name and address of the customer as they were on issue. */
  buyerText?: string;
  net?: Money;
  tax?: Money;
  total?: Money;
  customer!: Ref<Debtor, "invoices">;
  entry?: Ref<JournalEntry, "invoice", "0..1">;
  /** Who issued it; the booking itself is made by the module's account. */
  issuedBy?: Ref<Carrier, "issuedInvoices">;
  /** For a cancellation: why the invoice is taken back. */
  cancelReason?: string;
  /** For a cancellation: the invoice it takes back. */
  reverses?: Ref<Invoice, "reversedBy", "0..1">;
}

/** One position of an invoice. The VAT rate is the one of the revenue account. */
@ns("invoicing") @defaultView({ icon: "line.svg" }) @iconWeight(50)
export class Line {
  @partOf invoice!: Ref<Invoice, "lines">;
  position!: Int;
  description!: string;
  quantity!: Decimal<18, 6>;
  unit?: string;
  /** Price of one unit: net, or an end price with VAT if `priceIncludesTax`. */
  unitPrice!: Decimal<18, 6>;
  priceIncludesTax?: boolean;
  /** Id of the `catalog:Article` sold; text and price above are copies. */
  @indexed article?: string;
  account!: Ref<Account, "invoiceLines">;
}

/**
 * The billing of an open item: which invoice it comes from and when that went out. Attached by the
 * module when the item of an issued invoice is made, or when a clerk takes an older claim over.
 */
@ns("invoicing") @requires(OpenItem) @defaultView({ icon: "billing.svg" }) @iconWeight(20) @noClone
export class Billing {
  /** The day the invoice went out; empty while it has not, or when it did not arrive. */
  @indexed sentOn?: LocalDate;
  /** For a claim taken over: the reminder stage already reached. */
  startStage?: Int;
  /** For a claim from before this module: its invoice number. */
  externalNumber?: string;
  /** The day it became known that the invoice did not arrive. */
  invoiceReturnedOn?: LocalDate;
  billedInvoice?: Ref<Invoice, "billings", "0..1">;
}

/** Work mark: the next step of dunning for an open item. A stage beyond the last one of the
 *  customer group stands for the decision how to go on. */
@ns("invoicing") @requiresAll(OpenItem, Billing) @iconWeight(5) @noClone
export class NextReminder {
  @indexed remindOn!: LocalDate;
  nextStage!: Int;
  /** The day the schedule last looked at it. */
  @indexed checkedOn?: LocalDate;
  /** Why it was not reminded then. */
  @indexed heldBecause?: Enum<"smallAmount" | "blocked" | "instalments" | "paymentsNotBooked" | "setup" | "error">;
}

/** Work mark: a letter for this open item has not gone out yet. */
@ns("invoicing") @requires(OpenItem) @iconWeight(5) @noClone
export class Dispatching {
  @indexed dispatchingSince!: LocalDate;
}

/** Work mark: the open item was settled or is open again; the schedule `settle` brings its
 *  dunning in line. */
@ns("invoicing") @requires(OpenItem) @iconWeight(5) @noClone
export class Settle {
  @indexed settledOn!: LocalDate;
  /** The day the schedule could not read the item. */
  @indexed checkedOn?: LocalDate;
}

/** The last reminder brought nothing: somebody has to decide how to go on. */
@ns("invoicing") @requiresAll(OpenItem, Billing) @defaultView({ icon: "decision.svg", views: ["invoicing:decisions"] }) @iconWeight(15) @noClone
export class DecisionDue {
  @indexed decisionSince!: LocalDate;
}

/** The claim is pursued outside this module; dunning rests. */
@ns("invoicing") @requires(OpenItem) @iconWeight(5) @noClone
export class Outside {
  @indexed outsideSince!: LocalDate;
  outsideNote?: string;
}

/** No reminders until a day: for one open item, or for everything of a person or company. */
@ns("invoicing") @requires(OpenItem, Person, Company) @defaultView({ icon: "block.svg" }) @iconWeight(12) @noClone
export class DunningBlock {
  blockReason!: string;
  /** The last day of the block. */
  @indexed blockedUntil!: LocalDate;
}

/** How a debtor is invoiced. */
@ns("invoicing") @requires(Debtor) @iconWeight(5) @noClone
export class Customer {
  /** The way letters go; the one of the group if empty. */
  way?: Enum<"mail" | "letter">;
  /** Buys as a business, not as a consumer. */
  business?: boolean;
  customerGroup?: Ref<CustomerGroup, "customers">;
}

/** One reminder for one open item. Written only by the module. */
@ns("invoicing") @defaultView({ icon: "reminder.svg", views: ["invoicing:reminders"] }) @iconWeight(60) @notClonable
export class Reminder {
  @unique @identifying @indexed @searchable number!: string;
  @indexed stage!: Int;
  /** What was open when the reminder was written. */
  openAmount!: Money;
  fee!: Money;
  @indexed createdOn!: LocalDate;
  @indexed sentOn?: LocalDate;
  /** Taken back before it went out. */
  @indexed withdrawnBecause?: Enum<"paid" | "instalments" | "invoiceReturned" | "byHand" | "cancelled">;
  returnedOn?: LocalDate;
  /** The fee is booked but no longer claimed; its booking is still to be reversed in `accounting`. */
  @indexed feeToReverse?: boolean;
  item!: Ref<OpenItem, "reminders">;
  feeEntry?: Ref<JournalEntry, "reminderFee", "0..1">;
}

/** An agreement to pay an open item in instalments. The item stays one claim in `accounting`. */
@ns("invoicing") @defaultView({ icon: "plan.svg", views: ["invoicing:plans"] }) @iconWeight(55) @notClonable
export class InstalmentPlan {
  @indexed agreedOn!: LocalDate;
  /** What was open when the plan was agreed; the instalments add up to it. */
  agreedAmount!: Money;
  @indexed endedOn?: LocalDate;
  endReason?: Enum<"paid" | "missed" | "ended" | "cancelled">;
  planItem!: Ref<OpenItem, "instalmentPlans">;
}

/** One instalment: a day and an amount. */
@ns("invoicing") @defaultView({ icon: "plan.svg" }) @iconWeight(50) @notClonable
export class Instalment {
  @partOf plan!: Ref<InstalmentPlan, "instalments">;
  @indexed due!: LocalDate;
  amount!: Money;
}

/** Payment period, way of sending and reminder stages of a group of customers. */
@ns("invoicing") @defaultView({ icon: "group.svg", views: ["invoicing:groups"] }) @iconWeight(50)
export class CustomerGroup {
  @indexed @searchable name!: string;
  paymentDays!: Int;
  way!: Enum<"mail" | "letter">;
  /** Days after the last reminder until somebody has to decide. */
  decideAfterDays!: Int;
  /** Days an instalment may be late before the plan ends. */
  instalmentGraceDays!: Int;
}

/**
 * A reminder stage: after so many days, at this fee. The first stage counts from the due date (at
 * the earliest from the day the invoice went out), each further one from the reminder before. The
 * fee is a preliminary setting. In Germany a flat fee towards consumers may not hold.
 */
@ns("invoicing") @defaultView({ icon: "stage.svg" }) @iconWeight(50)
export class Stage {
  @partOf stageGroup!: Ref<CustomerGroup, "stages">;
  level!: Int;
  afterDays!: Int;
  fee!: Money;
}

/** The last number given in a series and year. Written only by the module. Kept as long as the module is active. */
@ns("invoicing") @iconWeight(5) @notClonable
export class Counter {
  @unique @identifying @indexed series!: string;
  last!: Int;
}

/** The account VAT of a rate is booked on. */
@ns("invoicing") @defaultView({ icon: "stage.svg" }) @iconWeight(50)
export class TaxAccount {
  @unique @indexed rate!: Decimal<5, 2>;
  taxBookedOn!: Ref<Account, "taxRates">;
}

/** The module's configuration. Who issues the invoices is `accounting:Issuer`. */
@ns("invoicing") @iconWeight(50) @notClonable
export class Config extends ModuleConfig {
  /** Reminders are written only when this is on. */
  dunningActive?: boolean;
  /** Prefix of invoice numbers, `R` if empty: `R-2027-0001`. */
  invoicePrefix?: string;
  /** Prefix of reminder numbers, `M` if empty. */
  reminderPrefix?: string;
  /** Below this open amount no reminder is written. */
  smallestAmount?: Money;
  /** Id of the `mail:Mailbox` letters are sent from; without it none is sent. */
  mailbox?: string;
  defaultGroup?: Ref<CustomerGroup, "defaultOf">;
  receivables?: Ref<Account, "receivablesOf">;
  feeAccount?: Ref<Account, "feesOf">;
}
