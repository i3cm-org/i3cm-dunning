# Operations of the invoicing module

Call them with `POST /v1/modules/invoicing/ops/<name>` and a JSON object. Days are `YYYY-MM-DD` in
the tenant's time zone.

| Operation | Parameters | Profile | What it does |
|---|---|---|---|
| `issue` | `id` of a draft, `version`? | `issuer` | numbers, books and freezes the invoice; with `version` (the `_version` read) only if nobody changed the draft since |
| `issueWaiting` | `ids` of journal entries, `date`? | `issuer` | issues the invoices of prepared entries; see [Prepared entries](#prepared-entries) |
| `addArticle` | `id` of a draft, `article`, `quantity`, `account` | `author` | needs `catalog` and its profile `reader`: a new position with text, unit and price of an article |
| `writeDraft` | `id`?, `version`?, `customer` (for a new one), `subject`?, `serviceStart`?, `serviceEnd`?, `date`?, `dueDate`?, `orderReference`?, `intro`?, `closing`?, `lines: [{id?, description, quantity, unit?, unitPrice, priceIncludesTax?, account}]` | `author` | writes a new draft or changes one, with all its positions; `lines` is the whole list, what is left out is deleted |
| `preview` | `lines` as above | `author` | what the positions add up to; writes nothing |
| `copyAsDraft` | `id` of an invoice | `author` | a new draft with the same customer, texts and positions |
| `cancel` | `id` of an issued invoice, `reason`, `fees`? | `issuer` | takes the invoice back in full; see [Cancelling](#cancelling) |
| `markSent` | `id`, `date`? | `clerk` | the letter went out: an open item stands for its invoice, a reminder, or the note `LetterMail` of a letter |
| `sendAgain` | `id` of a document or its note `LetterMail` | `clerk` | sends the letter by mail once more; see [Sending by mail](#sending-by-mail) |
| `markReturned` | `id`, `date`? | `clerk` | the letter did not arrive; it has to go out again |
| `withdrawReminder` | `id` of a reminder, `until`, `note`? | `clerk` | takes back a reminder that has not gone out and blocks the claim through `until`; then the stage is due again |
| `takeOver` | `id` of an open item, `sentOn`, `number` or `invoice`, `stage`? | `clerk` | looks after a claim from before; `invoice` only if no other claim belongs to it, else give its `number` |
| `agreeInstalments` | `id`, and `count` with `first`, or `instalments: [{due, amount}]` | `clerk` | instalments that add up to the open amount |
| `endInstalments` | `id` of the open item | `clerk` | ends the plan; dunning goes on where it stood |
| `decide` | `id`, `answer`: `remind`, `wait` (`until`, `note`) or `outside` (`note`?) | `clerk` | how to go on after the last stage |
| `resume` | `id` | `clerk` | back from `outside` |
| `dunningState` | `id` of an open item | reads the item | where a claim stands, what comes next, and why it is not reminded now |

A block is set by attaching `invoicing:DunningBlock` (`blockReason`, `blockedUntil`) to an open item
or a person or company. To end a block early, set
`blockedUntil` to yesterday; clerks may not detach it, since the right to do so would reach the whole person. For a
new block, change the one that is there.

Issued invoices, cancellations, reminders, the notes on letters sent and the counters of numbers are kept: deleting one is refused with `invoicing.not_deletable`,
for administrators too. Drafts may be deleted.

`issue` refuses invoice dates in the future. When two invoices are issued at the same moment, the kernel
may refuse one of them with `value.not_unique`: call it again, no number is lost. `lock.held` means that somebody called an operation
of the module in an explicit transaction, which holds the counter of the numbers until it ends.

While the module is not active, nothing keeps an administrator from deleting its objects. Numbers and series
of deleted objects stay taken, so that no number is given twice. After deleting a `Counter` that way, issuing in
its series is refused with `value.not_unique`; numbers go on
only with another `invoicePrefix` or `reminderPrefix` in the settings.

`dunningState` names the customer only to callers who may read the person or company.

## Prepared entries

Another module may prepare a draft in `accounting` and mark it with `invoiceState: pending`; it does not
need this module for that. `issueWaiting` then writes the invoice from the entry, sets `documentNumber`,
`documentDate`, `dueDate` and `invoiceState: issued`, and finalizes the entry, all in one order. The entry is
written with the caller's rights: besides `issuer` they need a desk of `accounting` with the entry, or
`accounting:chief`. Posting date, fiscal year, text and lines stay as they were prepared.

- Each credit line on a revenue account becomes a position with the text of the entry. The other
  credit lines have to be the VAT on them, on the accounts of the settings (`TaxAccount`) and up to a cent
  per rate; the invoice shows what is booked. The rate is that of the line (`taxCategory`, `taxRate`) or, if it
  says none, that of its account.
- The invoice is due after the payment period of the customer group, or on the entry's `dueDate` if
  that is later.
- One call issues up to 8 invoices and stops after three seconds. It answers `issued`
  (`[{id, invoice, number}]`), `skipped` (`[{id, why}]`) and `left`: call again with those.
- If `accounting` or the kernel refuses an entry, the call fails and nothing of it is written. Call it with
  each entry alone to find the one; the page `waiting` does that.

`why` lists reasons. `notWaiting`: the entry is finalized or not marked. `notAllowed`, `unreadable`: rights are
missing. `openTask`: a task at the entry or one of its lines is not done yet, so it cannot be finalized
(an open subtask of a task that is done is not recognized; the kernel then refuses the call as described above).
`exemptionReason`: a line without VAT that
says its category needs the reason too. `booking`: two lines on one revenue account with different VAT (use an account for each), not exactly one debit line on an account with open items, no revenue, or amounts
that do not fit. `servicePeriod`: it ends before it starts. Everything else names what is missing: `text`, `serviceStart` (`serviceEnd` will do), or
fields of `customer` and `issuer` as `issue` does. A skipped entry goes on waiting.

An entry at the desk of a module's account has to name in `issuedBy` who caused it, or `accounting` refuses it.

## Cancelling

In one order `cancel`

- writes a cancellation: an invoice of the kind `cancellation` with the next number of the same series,
  dated today, with the same positions at negative quantities and the amounts below zero. Of an invoice
  with more than 60 positions it has one per revenue account and kind of price instead, named after the
  invoice; the invoice itself keeps all of its positions. Its end
  `reverses` names the invoice, `cancelReason` says why;
- books the reversing entry with `accounting:reverse`. The open item is settled and marked `reversed`.
  What was paid stays with the customer as credit; paying it out is not up to this module;
- ends the block, the instalments and an open decision at the claim, and takes back reminders that
  have not gone out;
- drops the goods at `stock` that were not handed out yet. What the customer has already is not back
  in the stock by this: book it with `stock:receive` when it returns.

The reversal of a booking lies where the booking lies: for a prepared entry at the desk it was prepared at. It
is written by the module's account and names in `issuedBy` who cancelled. The module that prepared the
entry is not told; it can see the reversal at its entry (`reversedBy`).

Reminder fees are claims of their own. Unless `fees` is `false`, those of this invoice are taken back as
well; fees of reminders that never went out always are. The schedule `reverseFees` (every five
minutes, up to 8 at a time) books them back and clears `Reminder.feeToReverse`. It also does so for reminders taken back
because the invoice was paid or by hand. Unless exactly one open fiscal year covers today it waits.
It does not know of a fee booked back by hand without `JournalEntry.reverses`: clear the mark of such a
reminder, or it is booked back again.

A cancelled claim is never reminded. If a payment on it is returned after its credit was used up, the
item in `accounting` is open again and the customer owes the amount: look after it there.

The answer names the `cancellation` and its `number`. `send` is true if the invoice had gone out: then
the customer needs the cancellation too. It gets a document like the invoice (see [Letters](#letters)).

An invoice paid with a discount is refused by `accounting` (0.12.0, `accounting.discount_taken`): reverse the
payment first, cancel the invoice, then book the payment again without the discount. The fee of a reminder
paid that way is booked back once its payment is reversed.

An invoice is cancelled at most once, a cancellation never. To correct an invoice, cancel it, copy
it with `copyAsDraft` and change the copy.

| Error | Status | When |
|---|---|---|
| `invoicing.not_cancellable` | 409 | the invoice is a draft, a cancellation or cancelled already, or a claim under it comes from another booking |
| `accounting.already_reversed` | 409 | its booking was reversed in `accounting`, or somebody drafted that |
| `accounting.no_open_year` | 422 | there is no open fiscal year for today |

## Goods

A position may name an article of `catalog` (`article`). If `stock` is active, `issue` calls
`stock:handOver` with the articles sold, in the same order:

- Normally `stock` notes them as still to be handed out. The caller needs no profile of `stock`.
- With `handedOver` and `handedOverFrom` (a `stock:Location`) they leave the stock at once; the caller
  needs `stock:user`. What is not there stays open, and the invoice is issued all the same.

The answer of `stock` is in `handOver`. Quantities are added up per article, deductions taken off, and
the sum is rounded to three decimals. Articles that are not kept in stock are passed over.

If `stock` refuses the goods, for instance because an article is gone, the invoice is not issued:
`invoicing.goods_refused` names the articles and, in `cause`, what `stock` said.

`addArticle` checks that an article with VAT goes to a revenue account with VAT and the other way
round. It does not know which rate is the reduced one: choose the account accordingly.

## Rounding

1. Each position, quantity times price, is rounded to cents, half away from zero.
2. Net prices: VAT once per rate on their sum.
3. End prices (`priceIncludesTax`): VAT once per rate out of their sum; the net is the rest. The
   customer pays exactly the end prices.
4. When both kinds share a rate, each is worked out on its own and then added.

Issuing writes the VAT of the revenue account at the line of the entry (`taxCategory`, `taxRate`,
`exemptionReason`), so that a later change of the account leaves the invoice alone.

## Letters

Every issued invoice, every cancellation and every reminder gets one document (`dms:Document` with
`invoicing:Paper`) in the room `invoicing`. The schedule `letters` asks the module `tpl` for it within a
minute or so, up to 6 per run; a drone of `tpl` makes the PDF. Issuing does not wait for it, so a broken
template keeps nobody from issuing.

The same schedule brings three templates in German to the room `tpl` and finds them by their purpose. One that
exists is never touched, so authors may publish editions of their own; one that was deleted comes back, so
retire a template to stop its letters.

| Purpose | For |
|---|---|
| `invoicing:invoice` | invoice, with an embedded electronic invoice (Factur-X, EN 16931) |
| `invoicing:cancellation` | cancellation, the same as a credit note (type 381) that names the invoice |
| `invoicing:reminder.1` | reminder; `invoicing:reminder.2` and so on for later stages, else the stage before counts |

The data hold `positions` as agreed with the customer, end prices included, and `lines` with the same in net
prices, as the electronic invoice wants them. The VAT is the one booked. Issuer,
bank account and payment terms are those of the day the letter is made; the customer's address in the window is
that of the invoice. `intro` and `closing` are printed as plain text.

A letter that cannot be written, or has no template in force, is put off: `invoicing:LetterHeld` says why, and
it is tried again the next day (filter `lettersHeld`). A clerk may delete the object to have it tried at once.
Once the letter is written the note stays, without its day and its letter. Invoices issued
before this version get their documents too. A reminder that went out or was withdrawn before gets none.

If the drone fails, the document carries the failure of `tpl`; `tpl:steward`, assigned at the room `invoicing`,
sees it. `tpl:retry` uses the same data again. After a discard the empty document stays with its `Paper` and
no other is made; delete that document and the module asks for a new one.

An electronic invoice needs more than a printed one, so issuing asks for it (`missing`): an identifier of the
issuer (`sellerId`, `registration` or a VAT ID), the reason at accounts without VAT (`exemptionReason`), the VAT
IDs of both sides for reverse charge and the issuer's for exports.

## Sending by mail

With the module `mail` the letters go out by themselves. An administrator

1. gives the account of this module the profiles `mail:sender` and `dms:channelReader` at the room of one mailbox
   (the second one shows whether the mailbox is still in use), and
2. writes the id of that mailbox to `mailbox` of `invoicing:Config`.

Only letters made from then on are sent (`byMail` at `invoicing:Paper`), so older ones never go out all at once.
The schedule `dispatch` (every minute, up to 5 letters) hands a finished PDF to `mail:sendRendered`. It answers
`off` with what is missing: `module`, `off` (no mailbox set), `mailbox` (not to be read), `right`, `channel` (`dms:channelReader` is missing, or
the mailbox is no channel of `dms` yet: run `prepareStock` of `mail`), `retired` (the mailbox),
`smtp`, `sender`. Letters handed over before are followed all the same. 300 letters take about an hour. The text of the mail
is in German and fixed; the letter itself is the attachment.

`invoicing:LetterMail` says what became of a letter:

| `mailState` | Meaning |
|---|---|
| `queued` | handed to `mail` |
| `sent` | the mail server took it; the invoice or reminder gets `sentOn`, and the days to the next stage count |
| `failed` | it did not go out; `mailProblem` says why (`tooLarge`: a document over 1.5 MB) |
| `returned` | it bounced: as `markReturned`, nothing is reminded until it went out again |
| `byHand` | the customer gets letters (`letter`) or has no mail address (`noAddress`): print and post it, then `markSent` with the note, the claim or the reminder |
| `posted` | a clerk said that it went out |
| `again` | a clerk wants it sent once more |
| `dropped` | it need not go out: the reminder was `withdrawn`, or it went out before (`sentAlready`) |

Before a reminder goes out the module looks at the claim again; one that was paid, cancelled or blocked meanwhile
is withdrawn. One that is with `mail` already still goes out. A bounce is looked for once a day, as long as the mailbox
waits for one (`bounceWait`, 30 days by default); a later one is not noticed. An invoice paid before it went out is still
sent, and one cancelled before goes out ahead of its cancellation. The list "Not sent" (filter `mailTrouble`) shows what somebody has to look after.
`sendAgain {id}` (profile `clerk`; the note or the document) sends a letter once more, to the address the
customer has now. Do not send a failed letter again inside `mail`: this module would not learn of it.

## When a claim is reminded

Two schedules work through portions of 8 open items; a third books fees back (see
[Cancelling](#cancelling)). `remind` (every five minutes) takes those
whose day has come and that were not looked at today, and again those that waited for the payments
once these are confirmed up to today; `settle` (every two minutes) tidies up what
was paid or cancelled.

Whether the payments are booked is asked of `accounting` (`paymentsBooked`): the oldest day of all its payment
accounts counts, and it must not be older than three days. Without a payment account (`Account.payment`), or
while one of them was never confirmed, nobody is reminded. Confirm with `accounting:confirmPayments` or on the
page `payments`.

The first stage counts from the due date, at the earliest from the day the invoice went out. It comes two days
after the due date at the earliest, since payments of the day itself may not be booked yet. Each
further one counts from the day the reminder before went out. While a letter has not gone out,
nothing further is written. `NextReminder.heldBecause` says why a claim was passed over:

| Value | Meaning |
|---|---|
| `blocked` | a block at the claim, the person or the company |
| `instalments` | the plan is being kept |
| `smallAmount` | less is open than `smallestAmount` (1.00 unless set) |
| `paymentsNotBooked` | payments are not confirmed up to the day it fell due; for instalments, up to the day after the last day of grace |
| `setup` | the fee cannot be booked: an account or an open fiscal year is missing, or the fee has another currency |
| `error` | the open item or something it needs cannot be read |

A portion is one order: if the kernel refuses one item, the portion is rolled back and tried again.
Until that item is put right, the items after it wait as well: in `remind` for their reminder, in `settle`
also for being reminded again after a payment was taken back. The same holds for
a fee `accounting` refuses to book back. The runs of the schedules show the error.

## Where the user interface offers them

| View or page | Buttons |
|---|---|
| page `main` (author) | a new invoice: customer, dates, positions; the sums while typing |
| page `waiting` (issuer) | issue the invoices of prepared entries: choose, invoice date, progress, reasons |
| `drafts` | the same editor at the draft; issue, once everything is saved |
| `invoices` | copy as draft, cancel |
| `unsent` (invoices to send) | sent today, sent on another day |
| `toSend` (reminders to send) | sent today, sent on another day, take the reminder back |
| `reminders` | came back |
| `upcoming` | agree instalments, invoice came back |
| `decisions` | remind once more, wait, agree instalments, pursue elsewhere |
| `plans` | end the plan |
| page `payments` (`accounting:clerk`) | confirm in `accounting` that payments are booked |

Only through the API so far: `addArticle`, `takeOver`, `resume` and instalments of different amounts.
The buttons call the operations above; rights are checked there and nowhere else.
