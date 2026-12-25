// Invoice or cancellation with an embedded electronic invoice (Factur-X). The engine works out
// `totals` from `lines`; the table shows `positions`, which keep the prices the customer agreed to.
#import "/i3cm.typ": data, date, money, number

#let s = data.seller
#let b = data.buyer
#let pay = data.at("payment", default: (:))
#let opt(d, key) = d.at(key, default: none)
#let lines(..parts) = parts.pos().filter(x => x != none and x != "").join(linebreak())
#let town(p) = (opt(p, "postcode"), opt(p, "city")).filter(x => x != none).join(" ")
#let qty(v) = {
  let t = str(v)
  let fraction = if t.contains(".") { t.split(".").at(1).trim("0", at: end) } else { "" }
  number(t, decimals: fraction.len())
}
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

#let inv = data.invoice
#let cur = inv.currency
#let t = data.totals
#let cancels = opt(data, "cancels")
// a unit price may have more than two decimals; rounded, the line would not add up
#let price(v) = {
  let t = str(v)
  let fraction = if t.contains(".") { t.split(".").at(1).trim("0", at: end) } else { "" }
  if fraction.len() <= 2 { money(v, currency: cur) } else { number(t, decimals: fraction.len()) + "\u{a0}" + if cur == "EUR" { "€" } else { cur } }
}
#let title = if cancels != none [Stornorechnung] else [Rechnung]
#set document(title: title + " " + inv.number)

#facts(
  ([Datum], date(inv.date)),
  if opt(b, "number") != none { ([Kundennummer], b.number) },
  if opt(b, "vatId") != none { ([Ihre USt-IdNr.], b.vatId) },
  if opt(inv, "orderReference") != none { ([Ihr Zeichen], inv.orderReference) },
  if opt(inv, "period") != none {
    ([Leistung], if inv.period.start == inv.period.end [#date(inv.period.start)] else [#date(inv.period.start) – #date(inv.period.end)])
  },
)
#text(16pt, weight: "bold")[#title #inv.number]
#if opt(data, "subject") != none [\ #strong(data.subject)]
#v(3mm)

#if cancels != none [
  Hiermit nehmen wir die Rechnung #cancels.number vom #date(cancels.date) in voller Höhe zurück.
  #if opt(cancels, "reason") != none [Grund: #cancels.reason]
] else if opt(data, "intro") != none { data.intro }
#v(2mm)

#let ends = data.positions.any(p => p.includesTax)
#table(
  columns: (8mm, 1fr, 16mm, 16mm, 24mm, 13mm, 25mm),
  align: (right, left, right, left, right, right, right),
  stroke: (x, y) => if y == 0 { (bottom: 0.6pt) } else { (bottom: 0.3pt + luma(200)) },
  table.header([*Pos.*], [*Leistung*], [*Menge*], [*Einheit*], [*Einzelpreis*], [*USt.*], [*Betrag*]),
  ..data.positions.enumerate().map(((i, p)) => (
    str(i + 1), p.name, qty(p.quantity), p.unitName,
    price(p.unitPrice) + if p.includesTax [#super[1]],
    [#qty(p.vatRate) %],
    money(p.total, currency: cur) + if p.includesTax [#super[1]],
  )).flatten()
)
#if ends [#text(8pt)[#super[1] Endpreis einschließlich Umsatzsteuer]]

#align(right, table(columns: (auto, 30mm), stroke: none, align: (left, right),
  [Nettobetrag], money(t.net, currency: cur),
  ..t.taxes.filter(x => float(x.amount) != 0).map(x => (
    [#qty(x.rate) % USt. auf #money(x.base, currency: cur)], money(x.amount, currency: cur),
  )).flatten(),
  table.hline(stroke: 0.6pt),
  if cancels != none [*Stornobetrag*] else [*Rechnungsbetrag*], [*#money(t.gross, currency: cur)*],
))

#let reasons = opt(inv, "exemptionReasons")
#if reasons != none [#reasons.values().join(linebreak()) #v(2mm)]

#if cancels == none [
  #if opt(inv, "dueDate") != none [Bitte überweisen Sie den Betrag bis zum #date(inv.dueDate)#if opt(pay, "iban") != none [ auf das Konto #pay.iban] und geben Sie die Rechnungsnummer #inv.number an.]
  #if opt(inv, "paymentTerms") != none [#inv.paymentTerms]
  #if opt(data, "closing") != none [#v(2mm) #data.closing]
]
