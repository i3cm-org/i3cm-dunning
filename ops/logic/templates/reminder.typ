// Reminder of an unpaid invoice.
#import "/i3cm.typ": data, date, money

#let s = data.seller
#let b = data.buyer
#let pay = data.at("payment", default: (:))
#let opt(d, key) = d.at(key, default: none)
#let lines(..parts) = parts.pos().filter(x => x != none and x != "").join(linebreak())
#let town(p) = (opt(p, "postcode"), opt(p, "city")).filter(x => x != none).join(" ")
#set page(paper: "a4", margin: (left: 25mm, right: 20mm, top: 27mm, bottom: 32mm),
  footer: context [
    #set text(7.5pt, fill: luma(90))
    #grid(columns: (1fr, 1fr, auto), gutter: 4mm,
      lines(s.name, opt(s, "street"), town(s), opt(s, "email")),
      lines(
        if opt(s, "vatId") != none [USt-IdNr. #s.vatId],
        if opt(s, "taxNumber") != none [Steuernummer #s.taxNumber],
        opt(s, "registration"),
      ),
      lines(
        if opt(pay, "iban") != none [IBAN #pay.iban],
        if opt(pay, "bic") != none [BIC #pay.bic],
        [Seite #counter(page).display() von #counter(page).final().first()],
      ))
  ])
#set text(font: "Libertinus Serif", size: 10.5pt, lang: "de", region: "DE")

// address field after DIN 5008, form B
#place(top + left, dy: 18mm, block(width: 85mm, height: 45mm)[
  #text(7pt)[#(s.name, opt(s, "street"), town(s)).filter(x => x != none and x != "").join(" · ")] \
  #v(1mm)
  #if opt(data, "buyerText") != none { data.buyerText.split("\n").join(linebreak()) } else {
    lines(b.name, opt(b, "contactName"), opt(b, "street"), town(b),
      if opt(b, "country") != opt(s, "country") { opt(b, "country") })
  }
])
#v(68mm)
#let facts(..rows) = align(right, table(columns: 2, stroke: none, inset: (x: 0pt, y: 2pt), column-gutter: 6mm,
  align: (left, right), ..rows.pos().filter(x => x != none).flatten()))

#let r = data.reminder
#let inv = data.invoice
#let title = if r.stage <= 1 [Zahlungserinnerung] else [#r.stage. Mahnung]
#set document(title: title + " " + r.number)

#facts(
  ([Datum], date(r.date)),
  ([Mahnungsnummer], r.number),
  if opt(b, "number") != none { ([Kundennummer], b.number) },
)
#text(16pt, weight: "bold")[#title]
#v(3mm)

Guten Tag,

#if opt(inv, "number") != none [für unsere Rechnung #inv.number] else [für unsere Forderung]#if opt(inv, "date") != none [ vom #date(inv.date)]#if opt(inv, "dueDate") != none [, fällig am #date(inv.dueDate),] haben wir noch keinen vollständigen Zahlungseingang.

#align(right, table(columns: (auto, 30mm), stroke: none, align: (left, right),
  [Offener Betrag], money(r.openAmount, currency: r.currency),
  ..if r.hasFee { ([Mahngebühr], money(r.fee, currency: r.currency)) },
  ..if r.hasEarlierFees { ([Frühere Mahngebühren], money(r.earlierFees, currency: r.currency)) },
  table.hline(stroke: 0.6pt),
  [*Zu zahlen*], [*#money(r.total, currency: r.currency)*],
))

Bitte überweisen Sie den Betrag bis zum #date(r.payUntil)#if opt(pay, "iban") != none [ auf das Konto #pay.iban]#if opt(inv, "number") != none [ und geben Sie die Rechnungsnummer #inv.number an]. Haben Sie inzwischen bezahlt, ist dieses Schreiben gegenstandslos.

Mit freundlichen Grüßen \
#s.name
