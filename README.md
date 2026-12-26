# i3cm-dunning

The invoicing module of i3cm, namespace `invoicing:`. It issues invoices, books them in
[`accounting`](https://github.com/i3cm-org/i3cm-accounting) and reminds customers of claims that
are overdue.

The module is under development: nothing is released, and names may still change.

## What it does

- **Invoices.** A draft has positions with quantity, unit price and revenue account. A price is net
  or an end price with VAT. Issuing gives the invoice its number, books it, finalizes the entry and
  freezes the invoice, all in one order: either everything happens or nothing.
- **Customers** are persons or, with `accounting` 0.7.0, companies.
- **Reminders.** Each customer group has stages: after so many days, at this fee. A schedule writes
  the reminders that are due, each with a number of its own. A fee is booked as a claim of its own
  and is never reminded itself.
- **Articles and goods**, if the modules `catalog` and `stock` are active: a position takes text and
  price of an article, and issuing notes what is still to be handed out, or takes it out at once.
- **Exceptions.** A block until a day (for one claim or a whole person or company), instalments, a returned
  letter, claims taken over from before.
- **Prepared bookings.** Entries another module marked as waiting for an invoice, such as membership
  fees, get their invoices on the page `waiting`, many at once.
- **Cancelling.** A wrong invoice is taken back in full by a cancellation with a number of its own; what
  was paid stays with the customer as credit. Then copy the invoice as a draft and write it anew.
- **The end.** After the last stage somebody decides: remind once more, wait, agree instalments, or
  pursue the claim elsewhere.

Reminders are written only when dunning is switched on, and only while somebody confirmed in `accounting`
within the last three days that all payments are booked. Otherwise people would be reminded who have paid.

## Not yet

| Missing | Until then |
|---|---|
| Sending by mail or letter | the documents are made; `markSent` records that a letter went out |
| Noting that a cancellation went out | the answer of `cancel` says whether it has to (`send`) |
| Sets whose parts are taxed differently | a position per part, by hand |
| Tasks for the clerk | the views `unsent`, `toSend` and `decisions` |

## Setting up

1. Activate `accounting` (0.13.0 or later), `tasks` (0.8.0-alpha.3 or later), `dms` and `tpl` (0.5.0-alpha.3 or later), then `invoicing`. They have to be active before
   `invoicing` is updated, too: else it stays blocked (`module.upgrade_pending`) until the next sync. A drone with the
   worker `templates` makes the PDFs, see `tpl`. Activation makes the customer group "Standard" (14 days
   to pay, two stages of 14 days, no fee) and the settings.
2. In the settings (`invoicing:Config`) link the account of receivables; it must have open items.
   With fees, link an account for them too.
3. For each VAT rate add an `invoicing:TaxAccount`. Mark the bank and cash accounts in `accounting` as payment
   accounts (`payment`).
4. Fill in `accounting:Issuer` with name, address and tax number, and open a fiscal year.
5. Assign the profiles. Whoever confirms that payments are booked needs `accounting:clerk`. Switch `dunningActive` on when dunning may begin.

| Profile | For |
|---|---|
| `invoicing:reader` | who only looks things up |
| `invoicing:author` | who writes drafts |
| `invoicing:issuer` | who issues invoices; needs no profile of `accounting` |
| `invoicing:clerk` | who looks after dunning |
| `invoicing:admin` | settings and customer groups |

A flat reminder fee towards consumers may not hold in Germany; the fee is 0 until you set one.

The operations are described in [docs/operations.md](docs/operations.md).

## Building

```sh
cd ops && cargo test --workspace
cargo build --release --target wasm32-wasip2 -p invoicing-ops
```

The types need the kernel's `typecat` and the module `accounting`:

```sh
node $KERNEL/tools/typecat/typecat.mjs types --module accounting-0.7.0.tar.gz --module . --out catalog.json
```

## License

Apache-2.0, see [LICENSE](LICENSE).
