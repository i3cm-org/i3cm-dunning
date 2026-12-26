//! Whole flows against a small stand-in for the kernel and `accounting`: it carries out the orders
//! it is given, keeps both ends of references, refuses writes to frozen objects, and runs the hooks
//! on open items the way the kernel does.

use super::*;
use crate::money::{CENT, parse_decimal};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

/// `(reference, end at the holder, end at the target)`.
const REFS: &[(&str, &str, &str)] = &[
    (
        "accounting:JournalEntry.fiscalYear",
        "fiscalYear",
        "entries",
    ),
    ("accounting:JournalEntry.debtor", "debtor", "entries"),
    ("accounting:JournalEntry.reverses", "reverses", "reversedBy"),
    ("accounting:JournalLine.entry", "entry", "lines"),
    ("accounting:JournalLine.account", "account", "lines"),
    ("accounting:OpenItem.line", "line", "openItem"),
    ("accounting:OpenItem.debtor", "debtor", "openItems"),
    ("accounting:Clearing.item", "item", "clearings"),
    ("accounting:Clearing.by", "by", "clearings"),
    ("invoicing:Invoice.customer", "customer", "invoices"),
    ("invoicing:Invoice.entry", "entry", "invoice"),
    ("invoicing:Invoice.issuedBy", "issuedBy", "issuedInvoices"),
    ("invoicing:Invoice.reverses", "reverses", "reversedBy"),
    ("invoicing:Line.invoice", "invoice", "lines"),
    ("invoicing:Line.account", "account", "invoiceLines"),
    (
        "invoicing:Billing.billedInvoice",
        "billedInvoice",
        "billings",
    ),
    ("invoicing:Paper.paperInvoice", "paperInvoice", "papers"),
    ("invoicing:Paper.paperReminder", "paperReminder", "papers"),
    (
        "invoicing:LetterHeld.heldInvoice",
        "heldInvoice",
        "letterHolds",
    ),
    (
        "invoicing:LetterHeld.heldReminder",
        "heldReminder",
        "letterHolds",
    ),
    ("invoicing:LetterMail.mailedPaper", "mailedPaper", "mails"),
    ("tpl:Edition.template", "template", "editions"),
    ("tpl:Template.current", "current", "currentOf"),
    ("base:Room.parent", "parent", "rooms"),
    ("invoicing:Reminder.item", "item", "reminders"),
    ("invoicing:Reminder.feeEntry", "feeEntry", "reminderFee"),
    (
        "invoicing:InstalmentPlan.planItem",
        "planItem",
        "instalmentPlans",
    ),
    ("invoicing:Instalment.plan", "plan", "instalments"),
    ("invoicing:Stage.stageGroup", "stageGroup", "stages"),
    ("invoicing:Config.defaultGroup", "defaultGroup", "defaultOf"),
    (
        "invoicing:Config.receivables",
        "receivables",
        "receivablesOf",
    ),
    ("invoicing:Config.feeAccount", "feeAccount", "feesOf"),
    (
        "invoicing:TaxAccount.taxBookedOn",
        "taxBookedOn",
        "taxRates",
    ),
    (
        "invoicing:Customer.customerGroup",
        "customerGroup",
        "customers",
    ),
];

struct World {
    objects: RefCell<BTreeMap<String, Value>>,
    today: RefCell<String>,
    counter: Cell<u32>,
    clerk: Cell<bool>,
    /// What `accounting:paymentsBooked` answers.
    through: RefCell<Option<String>>,
    author: Cell<bool>,
    issuer: Cell<bool>,
    /// Is `stock` active, and what was it asked for?
    stock: Cell<bool>,
    mail: Cell<bool>,
    calls: RefCell<Vec<Value>>,
}

struct As<'a>(&'a World, bool);

fn eur(s: &str) -> Value {
    json!({ "amount": s, "currency": "EUR" })
}

impl World {
    /// An association with accounts, a year, an issuer and one customer, set up as on activation.
    fn new() -> World {
        let w = World {
            objects: RefCell::default(),
            today: RefCell::new("2027-01-10".into()),
            counter: Cell::new(0),
            clerk: Cell::new(true),
            through: RefCell::new(None),
            author: Cell::new(true),
            issuer: Cell::new(true),
            stock: Cell::new(false),
            mail: Cell::new(false),
            calls: RefCell::default(),
        };
        w.put(
            "recv",
            ACCOUNT,
            json!({ "number": "1200", "kind": "asset", "openItems": true }),
        );
        w.put(
            "rev19",
            ACCOUNT,
            json!({ "number": "8400", "kind": "revenue", "vatCategory": "S", "vatRate": "19.00" }),
        );
        w.put(
            "rev0",
            ACCOUNT,
            json!({ "number": "8100", "kind": "revenue", "vatCategory": "E", "exemptionReason": "club" }),
        );
        w.put(
            "vat19",
            ACCOUNT,
            json!({ "number": "1776", "kind": "liability" }),
        );
        w.put(
            "fees",
            ACCOUNT,
            json!({ "number": "8600", "kind": "revenue" }),
        );
        w.put(
            "y27",
            YEAR,
            json!({ "status": "open", "startDate": "2027-01-01", "endDate": "2027-12-31" }),
        );
        w.put("iss", ISSUER, json!({ "name": "TSV", "street": "Weg 1", "postcode": "10115", "city": "Berlin", "country": "DE", "taxNumber": "27/1", "registration": "VR 1" }));
        w.put(
            "erika",
            PERSON,
            json!({ "firstName": "Erika", "lastName": "Muster" }),
        );
        w.attach("erika", DEBTOR, json!({ "street": "Allee 2", "postcode": "10117", "city": "Berlin", "country": "DE", "email": "e@example.org" }));
        w.put("tax19", TAX_ACCOUNT, json!({ "rate": "19" }));
        w.link("invoicing:TaxAccount.taxBookedOn", "tax19", "vat19");
        for (id, name) in [
            ("root", "root"),
            ("room-inv", "invoicing"),
            ("room-tpl", "tpl"),
            ("other", "tpl"),
        ] {
            w.put(id, "base:Room", json!({ "name": name }));
        }
        w.link("base:Room.parent", "room-inv", "root");
        w.link("base:Room.parent", "room-tpl", "root");
        w.link("base:Room.parent", "other", "room-inv");
        setup::setup(&As(&w, true), &json!({ "on": "activate" })).unwrap();
        let cfg = w.only(CONFIG);
        w.link("invoicing:Config.receivables", &cfg, "recv");
        w.link("invoicing:Config.feeAccount", &cfg, "fees");
        w.set(&cfg, CONFIG, json!({ "dunningActive": true }));
        w
    }
    fn put(&self, id: &str, t: &str, values: Value) {
        let v = json!({ "id": id, "room": "room", "parts": [{ "type": t, "attributes": values }], "references": {}, "_version": 1, "frozen": false });
        assert!(
            self.objects.borrow_mut().insert(id.into(), v).is_none(),
            "{id} twice"
        );
    }
    fn attach(&self, id: &str, t: &str, values: Value) {
        let mut o = self.objects.borrow_mut();
        let v = o.get_mut(id).unwrap();
        assert!(!has(v, t), "{t} attached twice at {id}");
        v["parts"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "type": t, "attributes": values }));
    }
    fn set(&self, id: &str, t: &str, values: Value) {
        let mut o = self.objects.borrow_mut();
        let v = o.get_mut(id).unwrap_or_else(|| panic!("no {id}"));
        let p = v["parts"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|p| p["type"] == t);
        let p = p.unwrap_or_else(|| panic!("{t} is not attached at {id}"));
        for (k, x) in values.as_object().unwrap() {
            p["attributes"][k] = x.clone();
        }
    }
    fn link(&self, reference: &str, from: &str, to: &str) {
        let (_, a, b) = REFS
            .iter()
            .find(|r| r.0 == reference)
            .unwrap_or_else(|| panic!("no {reference}"));
        let mut o = self.objects.borrow_mut();
        for (id, end, other) in [(from, a, to), (to, b, from)] {
            let v = o.get_mut(id).unwrap_or_else(|| panic!("no {id}"));
            if v["references"][*end].is_null() {
                v["references"][*end] = json!([]);
            }
            v["references"][*end]
                .as_array_mut()
                .unwrap()
                .push(json!(other));
        }
    }
    fn all(&self, t: &str) -> Vec<String> {
        self.objects
            .borrow()
            .iter()
            .filter(|(_, v)| has(v, t))
            .map(|(id, _)| id.clone())
            .collect()
    }
    fn only(&self, t: &str) -> String {
        let all = self.all(t);
        assert_eq!(all.len(), 1, "{t}: {all:?}");
        all[0].clone()
    }
    fn view(&self, id: &str) -> Value {
        self.objects.borrow()[id].clone()
    }
    fn attr(&self, id: &str, t: &str, k: &str) -> Value {
        part(&self.view(id), t).unwrap_or_else(|| panic!("{t} is not attached at {id}"))[k].clone()
    }
    fn on(&self, day: &str) -> &World {
        *self.today.borrow_mut() = day.into();
        self
    }
    /// The payments are booked through today.
    fn booked(&self) {
        *self.through.borrow_mut() = Some(self.today.borrow().clone());
    }
    /// Payments booked through today, then the schedule.
    fn morning(&self, day: &str) -> Value {
        self.on(day);
        self.booked();
        self.scheduled(dunning::remind)
    }
    fn run(&self, op: fn(&dyn Host, &Value) -> Result<Value, String>, p: Value) -> Value {
        op(&As(self, false), &p).unwrap_or_else(|e| panic!("{e}"))
    }
    fn scheduled(&self, op: fn(&dyn Host, &Value) -> Result<Value, String>) -> Value {
        op(&As(self, true), &json!({})).unwrap_or_else(|e| panic!("{e}"))
    }
    fn fails(&self, op: fn(&dyn Host, &Value) -> Result<Value, String>, p: Value) -> Value {
        let before = self.objects.borrow().clone();
        let e = op(&As(self, false), &p).expect_err("should be refused");
        assert_eq!(
            before,
            *self.objects.borrow(),
            "a refused operation wrote something"
        );
        serde_json::from_str(&e).unwrap()
    }
    /// A draft with one position per `(quantity, price, account)`.
    fn draft(&self, lines: &[(&str, &str, &str)]) -> String {
        self.draft_for("erika", lines)
    }
    fn draft_for(&self, customer: &str, lines: &[(&str, &str, &str)]) -> String {
        let id = format!("d{}", self.counter.get());
        self.counter.set(self.counter.get() + 1);
        self.put(
            &id,
            INVOICE,
            json!({ "kind": "invoice", "status": "draft", "serviceStart": "2027-01-01" }),
        );
        self.link("invoicing:Invoice.customer", &id, customer);
        for (i, (q, p, a)) in lines.iter().enumerate() {
            let l = format!("{id}l{i}");
            self.put(
                &l,
                LINE,
                json!({ "position": i + 1, "description": "Work", "quantity": q, "unitPrice": p }),
            );
            self.link("invoicing:Line.invoice", &l, &id);
            self.link("invoicing:Line.account", &l, a);
        }
        id
    }
    /// An issued and sent invoice of 100.00 without VAT; answers its open item.
    fn sent(&self) -> String {
        let d = self.draft(&[("1", "100", "rev0")]);
        self.run(issue::issue, json!({ "id": d }));
        let item = self.billing_of(&d);
        self.run(billing::mark_sent, json!({ "id": item }));
        item
    }
    fn billing_of(&self, invoice: &str) -> String {
        first_end(&self.view(invoice), "billings").expect("no billing")
    }
    /// What `accounting` does when a payment is booked or taken back.
    fn pay(&self, item: &str, open: &str) {
        let was = self.attr(item, OPEN_ITEM, "status") == "cleared";
        let now = open == "0.00";
        self.set(
            item,
            OPEN_ITEM,
            json!({ "openAmount": eur(open), "status": if now { "cleared" } else { "partial" } }),
        );
        let p = json!({ "phase": "after", "id": item });
        match (was, now) {
            (false, true) => drop(billing::item_settled(&As(self, false), &p).unwrap()),
            (true, false) => drop(billing::item_opened(&As(self, false), &p).unwrap()),
            _ => {}
        }
    }
    /// What `accounting:reverse` does, as far as this module sees it.
    fn reverse(&self, p: &Value) -> Result<Value, String> {
        let id = p["id"].as_str().unwrap();
        let v = self.view(id);
        if first_end(&v, "reversedBy").is_some() {
            return Err(error("accounting.already_reversed", 409, "", "", json!({})));
        }
        let new = format!("reversal-{id}");
        self.put(
            &new,
            ENTRY,
            json!({ "status": "finalized", "documentNumber": p["documentNumber"], "postingDate": p["postingDate"], "text": p["reason"] }),
        );
        self.link("accounting:JournalEntry.reverses", &new, id);
        let item = format!("item-{id}");
        let open = self.attr(&item, OPEN_ITEM, "status") != "cleared";
        self.set(
            &item,
            OPEN_ITEM,
            json!({ "openAmount": eur("0.00"), "status": "cleared", "reversed": true }),
        );
        if open {
            billing::item_settled(&As(self, true), &json!({ "phase": "after", "id": item }))?;
        }
        Ok(json!({ "id": id, "reversal": new, "status": "finalized" }))
    }
    fn state(&self, item: &str) -> Value {
        self.run(dunning::dunning_state, json!({ "id": item }))
    }
    fn next(&self, item: &str) -> (String, i64) {
        let v = self.view(item);
        let n = part(&v, NEXT).expect("no next reminder");
        (
            n["remindOn"].as_str().unwrap().into(),
            n["nextStage"].as_i64().unwrap(),
        )
    }
    fn last_reminder(&self, item: &str) -> String {
        self.view(item)["references"]["reminders"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .as_str()
            .unwrap()
            .into()
    }
}

impl Host for As<'_> {
    fn get(&self, id: &str) -> Result<Value, String> {
        let mut v = self
            .0
            .objects
            .borrow()
            .get(id)
            .cloned()
            .ok_or_else(|| error("object.not_found", 404, id, "", json!({})))?;
        // like the kernel: the module's account is not told the rooms of others
        v.as_object_mut().unwrap().remove("room");
        Ok(v)
    }
    fn ends(&self, id: &str, end: &str, offset: u32, limit: u32) -> Result<Vec<String>, String> {
        let v = self.get(id)?;
        let all = v["references"][end].as_array().cloned().unwrap_or_default();
        Ok(all
            .iter()
            .skip(offset as usize)
            .take(limit as usize)
            .map(|x| x.as_str().unwrap().into())
            .collect())
    }
    fn order(&self, given: &Value) -> Result<Value, String> {
        let w = self.0;
        let ops = given.get("ops").unwrap_or(given);
        for (id, v) in given["expectVersions"].as_object().into_iter().flatten() {
            assert_eq!(w.view(id)["_version"], *v);
        }
        let mut names = Map::new();
        let mut entries = vec![];
        for op in ops.as_array().unwrap() {
            let real = |k: &str| {
                let s = op[k]
                    .as_str()
                    .unwrap_or_else(|| panic!("{k} missing in {op}"));
                names
                    .get(s)
                    .and_then(Value::as_str)
                    .unwrap_or(s)
                    .to_string()
            };
            let writable =
                |id: &str| assert_eq!(w.view(id)["frozen"], false, "{id} is frozen: {op}");
            match op["op"].as_str().unwrap() {
                "create" => {
                    let (t, values) = op["types"].as_object().unwrap().iter().next().unwrap();
                    match op["sameRoomsAs"].as_str() {
                        Some(like) => {
                            assert!(op["room"].is_null() && w.objects.borrow().contains_key(like))
                        }
                        None if t.starts_with("tpl:") => assert_eq!(op["room"], "room-tpl"),
                        None => assert_eq!(op["room"], "room-inv", "{op}"),
                    }
                    let name = op["ref"].as_str().unwrap();
                    let id = format!("{name}-{}", w.counter.get());
                    w.counter.set(w.counter.get() + 1);
                    if let Some(n) = values.get("number") {
                        let twice = w.all(t).iter().any(|o| w.attr(o, t, "number") == *n);
                        assert!(!twice, "number {n} twice");
                    }
                    w.put(&id, t, values.clone());
                    if t == ENTRY {
                        entries.push(id.clone());
                    }
                    assert!(
                        names.insert(name.into(), json!(id)).is_none(),
                        "{name} twice"
                    );
                }
                "update" => {
                    let id = real("id");
                    writable(&id);
                    for (t, values) in op["types"].as_object().unwrap() {
                        w.set(&id, t, values.clone());
                        if t == ENTRY && values["status"] == "finalized" {
                            assert!(!self.1, "a prepared entry is finalized by the caller");
                            entries.push(id.clone());
                        }
                    }
                }
                "attach" => w.attach(
                    &real("id"),
                    op["type"].as_str().unwrap(),
                    op["values"].clone(),
                ),
                "detach" => {
                    let mut o = w.objects.borrow_mut();
                    let parts = o.get_mut(&real("id")).unwrap()["parts"]
                        .as_array_mut()
                        .unwrap();
                    let n = parts.len();
                    parts.retain(|p| p["type"] != op["type"]);
                    assert_eq!(parts.len() + 1, n, "nothing to detach: {op}");
                }
                "link" => {
                    writable(&real("from"));
                    w.link(
                        op["reference"].as_str().unwrap(),
                        &real("from"),
                        &real("to"),
                    );
                }
                "unlink" => {
                    let id = real("id");
                    writable(&id);
                    let end = op["end"].as_str().unwrap();
                    let others = w.view(&id)["references"][end].clone();
                    let mut o = w.objects.borrow_mut();
                    o.get_mut(&id).unwrap()["references"][end] = json!([]);
                    for other in others.as_array().unwrap() {
                        let there = o.get_mut(other.as_str().unwrap()).unwrap();
                        for (_, list) in there["references"].as_object_mut().unwrap() {
                            list.as_array_mut().unwrap().retain(|x| *x != json!(id));
                        }
                    }
                }
                "delete" => {
                    let id = real("id");
                    writable(&id);
                    let mut o = w.objects.borrow_mut();
                    o.remove(&id).unwrap();
                    for v in o.values_mut() {
                        for (_, list) in v["references"].as_object_mut().into_iter().flatten() {
                            list.as_array_mut().unwrap().retain(|x| *x != json!(id));
                        }
                    }
                }
                "content" => assert!(op["ticket"].as_str().unwrap().contains("i3cm.typ")),
                "freeze" => {
                    w.objects.borrow_mut().get_mut(&real("id")).unwrap()["frozen"] = json!(true)
                }
                other => panic!("operation {other}"),
            }
        }
        // `accounting`: a finalized entry balances and gets open items, which run the hook
        for e in entries {
            let v = w.view(&e);
            let mut balance = 0;
            for l in v["references"]["lines"].as_array().unwrap() {
                let l = l.as_str().unwrap();
                let lv = w.view(l);
                let p = part(&lv, ENTRY_LINE).unwrap();
                let (a, _) = money::parse_money(&p["amount"]).unwrap();
                let debit = p["side"] == "debit";
                balance += if debit { a } else { -a };
                let account = first_end(&lv, "account").unwrap();
                if debit && w.attr(&account, ACCOUNT, "openItems") == true {
                    let item = format!("item-{e}");
                    w.put(&item, OPEN_ITEM, json!({ "dueDate": w.attr(&e, ENTRY, "dueDate"), "amount": p["amount"], "openAmount": p["amount"], "status": "open" }));
                    w.link("accounting:OpenItem.line", &item, l);
                    if let Some(d) = first_end(&v, "debtor") {
                        w.link("accounting:OpenItem.debtor", &item, &d);
                    }
                    billing::item_opened(self, &json!({ "phase": "after", "id": item }))?;
                }
            }
            assert_eq!(balance, 0, "entry {e} does not balance");
        }
        Ok(Value::Object(names))
    }
    fn may(&self, id: &str, art: &str) -> Result<bool, String> {
        Ok(match art {
            "freeze" => self.0.issuer.get(),
            "write@accounting:JournalEntry" => id != "elsewhere",
            "read" => self.0.objects.borrow().contains_key(id),
            "create@mail:SendRight" | "create@mail:Mail" => id == "room-mail",
            "create@invoicing:InstalmentPlan" => self.0.clerk.get(),
            "create@invoicing:Invoice" => self.0.author.get(),
            other => panic!("may {other}"),
        })
    }
    fn query(&self, t: &str, f: &Value) -> Result<Value, String> {
        let w = self.0;
        let today = w.today.borrow().clone();
        let matches = |id: &String| {
            let v = w.view(id);
            let p = part(&v, t).unwrap();
            if let Some(eq) = f["equals"].as_object() {
                return eq.iter().all(|(k, x)| p.get(k) == Some(x));
            }
            match f["where"].as_str() {
                None => true,
                Some(s) if s.starts_with("purpose.startsWith(") => true,
                Some("name = 'tpl'") => p["name"] == "tpl",
                Some(s) if s.starts_with("purpose = '") => p["purpose"] == s[11..s.len() - 1],
                Some("@invoicing:toMail") => {
                    let paper = part(&v, letters::PAPER).unwrap();
                    paper.get("byMail") == Some(&json!(true)) && first_end(&v, "mails").is_none()
                }
                Some("mailState = 'again'") => p["mailState"] == "again",
                Some("mailState = 'queued'") => p["mailState"] == "queued",
                Some("mailState = 'sent' and watchUntil >= today() and checkedOn < today()") => {
                    p["mailState"] == "sent"
                        && p["watchUntil"]
                            .as_str()
                            .is_some_and(|d| d >= today.as_str())
                        && p["checkedOn"].as_str().is_some_and(|d| d < today.as_str())
                }
                Some("heldOn < today()") => {
                    p["heldOn"].as_str().is_some_and(|d| d < today.as_str())
                }
                Some("@invoicing:invoiceUnwritten") => {
                    p["status"] == "issued"
                        && first_end(&v, "papers")
                            .or(first_end(&v, "letterHolds"))
                            .is_none()
                }
                Some("@invoicing:reminderUnwritten") => {
                    text(p, "sentOn").is_none()
                        && text(p, "withdrawnBecause").is_none()
                        && first_end(&v, "papers")
                            .or(first_end(&v, "letterHolds"))
                            .is_none()
                }
                Some("checkedOn.empty() or checkedOn < today()") => p
                    .get("checkedOn")
                    .and_then(Value::as_str)
                    .is_none_or(|c| c < today.as_str()),
                Some("status = 'open'") => p["status"] == "open",
                Some("feeToReverse = true") => p.get("feeToReverse") == Some(&json!(true)),
                Some(s)
                    if s.starts_with(
                        "remindOn <= today() and (checkedOn.empty() or checkedOn < today()",
                    ) =>
                {
                    let waited = s.ends_with(" or heldBecause = 'paymentsNotBooked')");
                    assert!(waited || s.ends_with("< today())"), "filter {s}");
                    p["remindOn"].as_str().unwrap() <= today.as_str()
                        && (p
                            .get("checkedOn")
                            .and_then(Value::as_str)
                            .is_none_or(|c| c < today.as_str())
                            || waited && p["heldBecause"] == "paymentsNotBooked")
                }
                Some(s) if s.starts_with("bookedThrough >= '") => {
                    p["bookedThrough"].as_str().unwrap() >= &s[18..28]
                }
                Some(other) => panic!("filter {other}"),
            }
        };
        let limit = f["limit"].as_u64().unwrap_or(100) as usize;
        let ids: Vec<Value> = w
            .all(t)
            .iter()
            .filter(|id| matches(id))
            .take(limit)
            .map(|id| json!({ "id": id }))
            .collect();
        Ok(if f["equals"].is_object() {
            json!(ids)
        } else {
            json!({ "items": ids, "next": null })
        })
    }
    fn call(&self, op: &str, p: &Value) -> Result<Value, String> {
        assert_eq!(
            self.1,
            ["accounting:", "tpl:", "mail:"]
                .iter()
                .any(|n| op.starts_with(n)),
            "{op} as the wrong one"
        );
        match op {
            "accounting:paymentsBooked" => Ok(json!({ "through": *self.0.through.borrow() })),
            "accounting:reverse" => self.0.reverse(p),
            "tpl:check" => {
                assert!(self.get(p["edition"].as_str().unwrap()).is_ok());
                Ok(json!({ "findings": [{ "level": "info", "id": "tpl.placeholders_unchecked" }] }))
            }
            "tpl:publish" => {
                let series = p["template"].as_str().unwrap();
                let edition = first_end(&self.0.view(series), "editions").unwrap();
                self.0.link("tpl:Template.current", series, &edition);
                Ok(json!({ "edition": edition, "number": 1 }))
            }
            "tpl:request" => {
                let id = format!("doc{}", self.0.counter.get());
                self.0.counter.set(self.0.counter.get() + 1);
                let mut values = p["mark"]["values"].clone();
                values["data"] = p["data"].clone();
                values["template"] = p["template"].clone();
                self.0.put(&id, letters::PAPER, values);
                self.0.attach(&id, "dms:Document", json!({}));
                self.0.attach(
                    &id,
                    "tpl:Generated",
                    json!({ "generatedAt": "2027-01-01T00:00:00Z" }),
                );
                for (reference, to) in p["mark"]["links"].as_object().unwrap() {
                    self.0.link(reference, &id, to.as_str().unwrap());
                }
                Ok(json!({ "document": id, "state": "open" }))
            }
            "mail:sendRendered" => {
                let item = &p["items"][0];
                let key = item["key"].as_str().unwrap().to_string();
                assert!(!self.0.objects.borrow().contains_key(&key), "{key} twice");
                self.0.calls.borrow_mut().push(p.clone());
                if item["to"][0] == "refused@example.org" {
                    return Ok(
                        json!({ "results": [{ "error": { "error_id": "mail.bad_address" } }] }),
                    );
                }
                self.0.put(&key, "mail:SendLog", json!({}));
                Ok(json!({ "results": [{ "id": key }] }))
            }
            "stock:cancelHandOver" => {
                self.0.calls.borrow_mut().push(p.clone());
                Ok(json!({ "cancelled": 1 }))
            }
            "stock:handOver" => {
                assert_eq!(self.0.view(p["concerns"].as_str().unwrap())["frozen"], true);
                assert!(
                    self.0.stock.get(),
                    "a call to a module that is not active fails the order"
                );
                if p["lines"][0]["article"] == "gone" {
                    return Err(error(
                        "object.not_found",
                        404,
                        "no such object",
                        "",
                        json!({}),
                    ));
                }
                if p["lines"][0]["article"] == "twice" {
                    return Ok(json!({ "handOver": "h0", "repeated": true }));
                }
                self.0.calls.borrow_mut().push(p.clone());
                Ok(json!({ "handOver": "h1" }))
            }
            "catalog:articleData" => Ok(
                json!({ "product": true, "active": p["article"] != "old", "name": "Shirt", "unit": "piece" }),
            ),
            "catalog:priceOf" => {
                let mut v = json!({ "price": { "amount": "15.00", "currency": "EUR" }, "includesTax": true, "taxClass": "standard" });
                if p["article"] == "set" {
                    v["items"] = json!([]);
                }
                Ok(v)
            }
            other => panic!("call {other}"),
        }
    }
    fn upload(&self, data: &[u8]) -> Result<String, String> {
        Ok(String::from_utf8(data.to_vec()).unwrap())
    }
    fn modules(&self) -> Result<Value, String> {
        // installed on the instance all the time, active in the tenant or not
        Ok(
            json!([{ "name": "accounting", "active": true }, { "name": "stock", "active": self.0.stock.get() }, { "name": "mail", "active": self.0.mail.get() }]),
        )
    }
    fn rooms(&self) -> Result<Value, String> {
        Ok(json!({ "invoicing": "room-inv" }))
    }
    fn me(&self) -> String {
        if self.1 {
            "system".into()
        } else {
            "erika".into()
        }
    }
    fn today(&self) -> Result<String, String> {
        Ok(self.0.today.borrow().clone())
    }
    fn system(&self) -> Result<Box<dyn Host + '_>, String> {
        Ok(Box::new(As(self.0, true)))
    }
}

#[test]
fn days() {
    assert_eq!(dates::add("2027-12-31", 1), "2028-01-01");
    assert_eq!(dates::add("2028-03-01", -1), "2028-02-29");
    assert_eq!(dates::add_months("2027-01-31", 1).unwrap(), "2027-02-28");
    assert_eq!(dates::add_months("2027-11-30", 3).unwrap(), "2028-02-29");
    for bad in ["2027-02-29", "2027-13-01", "2027-1-01", "", "2027-01-0é"] {
        assert!(dates::parse(bad).is_none(), "{bad}");
    }
    let mut d = dates::parse("1999-12-25").unwrap();
    for _ in 0..1500 {
        assert_eq!(dates::parse(&dates::format(d)), Some(d));
        d += 7;
    }
}

#[test]
fn an_invoice_is_numbered_booked_and_frozen_in_one_order() {
    let w = World::new();
    // 3 × 33.335 = 100.005 → 100.01; VAT once from the sum of the rate
    let d = w.draft(&[
        ("3", "33.335", "rev19"),
        ("0.5", "80", "rev19"),
        ("1", "20", "rev0"),
    ]);
    let out = w.run(issue::issue, json!({ "id": d }));
    assert_eq!(out["number"], "R-2027-0001");
    assert_eq!(out["total"], "186.61"); // 140.01 + 26.60 + 20.00
    assert_eq!(out["dueDate"], "2027-01-24");
    let v = w.view(&d);
    assert_eq!(v["frozen"], true);
    assert_eq!(
        w.attr(&d, INVOICE, "buyerText"),
        "Erika Muster\nAllee 2\n10117 Berlin\nDE"
    );
    assert_eq!(v["references"]["issuedBy"], json!(["erika"]));
    let entry = first_end(&v, "entry").unwrap();
    assert_eq!(w.attr(&entry, ENTRY, "documentNumber"), "R-2027-0001");
    assert_eq!(
        w.view(&entry)["references"]["lines"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let item = w.billing_of(&d);
    assert!(has(&w.view(&item), DISPATCHING));
    assert!(
        !has(&w.view(&item), NEXT),
        "nothing is reminded before the invoice went out"
    );
    let e = w.draft(&[("1", "5", "rev0")]);
    assert_eq!(
        w.run(issue::issue, json!({ "id": e }))["number"],
        "R-2027-0002"
    );
    assert_eq!(
        w.fails(issue::issue, json!({ "id": e }))["error_id"],
        "invoicing.already_issued"
    );
}

#[test]
fn numbers_start_anew_each_year() {
    let w = World::new();
    w.put(
        "y28",
        YEAR,
        json!({ "status": "open", "startDate": "2028-01-01", "endDate": "2028-12-31" }),
    );
    let d = w.draft(&[("1", "5", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    let d = w.on("2028-01-02").draft(&[("1", "5", "rev0")]);
    assert_eq!(
        w.run(issue::issue, json!({ "id": d }))["number"],
        "R-2028-0001"
    );
}

#[test]
fn what_is_missing_is_named_and_no_number_is_lost() {
    let w = World::new();
    let d = w.draft(&[]);
    w.set("erika", DEBTOR, json!({ "street": "", "email": null }));
    w.set("iss", ISSUER, json!({ "taxNumber": null }));
    w.set("y27", YEAR, json!({ "status": "closed" }));
    let e = w.fails(issue::issue, json!({ "id": d }));
    assert_eq!(
        e["params"]["missing"],
        json!([
            "customer.email",
            "customer.street",
            "fiscalYear",
            "issuer.taxNumber",
            "lines"
        ])
    );
    assert!(w.all(COUNTER).is_empty());
    // by letter no mail address is needed
    w.attach("erika", CUSTOMER, json!({ "way": "letter" }));
    let e = w.fails(issue::issue, json!({ "id": d }));
    assert!(
        !e["params"]["missing"]
            .as_array()
            .unwrap()
            .contains(&json!("customer.email"))
    );
}

#[test]
fn positions_that_cannot_be_booked_are_refused() {
    let w = World::new();
    for lines in [
        &[("1", "0", "rev0")][..],
        &[("1", "-5", "rev0")],
        &[("x", "5", "rev0")],
        &[("1", "5", "recv")],
        &[("1", "5", "fees")],
    ] {
        let d = w.draft(lines);
        assert_eq!(
            w.fails(issue::issue, json!({ "id": d }))["error_id"],
            "invoicing.bad_line",
            "{lines:?}"
        );
    }
    // a deduction is fine as long as its account stays positive
    let d = w.draft(&[("2", "50", "rev0"), ("1", "-10", "rev0")]);
    assert_eq!(w.run(issue::issue, json!({ "id": d }))["total"], "90.00");
}

#[test]
fn only_who_may_does() {
    let w = World::new();
    let item = w.sent();
    let d = w.draft(&[("1", "5", "rev0")]);
    w.issuer.set(false);
    assert_eq!(
        w.fails(issue::issue, json!({ "id": d }))["error_id"],
        "invoicing.not_allowed"
    );
    let line = first_end(&w.view(&d), "lines").unwrap();
    w.attach(&line, "tasks:Open", json!({}));
    assert_eq!(
        w.fails(issue::issue, json!({ "id": d }))["error_id"],
        "invoicing.open_task"
    );
    w.clerk.set(false);
    for (op, p) in [
        (
            billing::mark_returned as fn(&dyn Host, &Value) -> Result<Value, String>,
            json!({ "id": item }),
        ),
        (
            plan::agree,
            json!({ "id": item, "count": 2, "first": "2027-02-01" }),
        ),
        (dunning::decide, json!({ "id": item, "answer": "outside" })),
    ] {
        assert_eq!(w.fails(op, p)["error_id"], "invoicing.not_allowed");
    }
}

#[test]
fn reminders_follow_the_stages_up_to_the_decision() {
    let w = World::new();
    let item = w.sent();
    assert_eq!(w.next(&item), ("2027-02-07".into(), 1)); // due on 24 January plus 14 days
    assert_eq!(w.morning("2027-02-06")["written"], 0);
    assert_eq!(w.morning("2027-02-07")["written"], 1);
    let first = w.last_reminder(&item);
    assert_eq!(w.attr(&first, REMINDER, "number"), "M-2027-0001");
    assert_eq!(w.all(ENTRY).len(), 1, "no booking without a fee");
    // the letter still lies in the office: the stage is not written twice
    for day in ["2027-02-07", "2027-02-08", "2027-03-30"] {
        assert_eq!(w.morning(day)["written"], 0);
    }
    w.on("2027-02-10")
        .run(billing::mark_sent, json!({ "id": first }));
    assert!(!has(&w.view(&item), DISPATCHING));
    assert_eq!(w.next(&item), ("2027-02-24".into(), 2)); // from the day it went out
    assert_eq!(w.morning("2027-02-24")["written"], 1);
    let second = w.last_reminder(&item);
    w.run(billing::mark_sent, json!({ "id": second }));
    w.morning("2027-03-10");
    assert!(has(&w.view(&item), DECISION));
    assert!(!has(&w.view(&item), NEXT));
    assert_eq!(w.state(&item)["state"], "decision");
    // once more
    w.run(dunning::decide, json!({ "id": item, "answer": "remind" }));
    let third = w.last_reminder(&item);
    assert_eq!(w.attr(&third, REMINDER, "stage"), 2);
    w.run(billing::mark_sent, json!({ "id": third }));
    w.morning("2027-03-24");
    w.run(
        dunning::decide,
        json!({ "id": item, "answer": "wait", "until": "2027-04-01", "note": "asked for time" }),
    );
    assert_eq!(w.morning("2027-03-30")["held"], 1);
    w.morning("2027-04-02");
    assert!(has(&w.view(&item), DECISION) && !has(&w.view(&item), BLOCK));
    w.run(dunning::decide, json!({ "id": item, "answer": "outside" }));
    w.morning("2027-06-01");
    assert_eq!(w.state(&item)["state"], "outside");
    w.run(billing::resume, json!({ "id": item }));
    assert!(has(&w.view(&item), NEXT));
}

#[test]
fn nothing_is_reminded_unless_payments_are_booked() {
    let w = World::new();
    let item = w.sent();
    w.on("2027-02-05").booked();
    assert_eq!(
        w.on("2027-02-09").scheduled(dunning::remind)["skipped"],
        "paymentsNotBooked"
    );
    assert_eq!(w.state(&item)["why"], "paymentsNotBooked");
    // recent, but not up to the day the reminder fell due
    assert_eq!(w.on("2027-02-08").scheduled(dunning::remind)["held"], 1);
    assert_eq!(w.attr(&item, NEXT, "heldBecause"), "paymentsNotBooked");
    // not again before they are booked, and the same day once they are
    assert_eq!(w.scheduled(dunning::remind)["held"], 0);
    w.booked();
    assert_eq!(w.scheduled(dunning::remind)["written"], 1);
    assert_eq!(
        w.scheduled(dunning::remind),
        json!({ "written": 0, "held": 0 })
    );
    // no payment account, or one of them was never confirmed
    *w.through.borrow_mut() = None;
    assert_eq!(
        w.on("2027-02-09").scheduled(dunning::remind)["skipped"],
        "paymentsNotBooked"
    );
    let plan = json!({ "phase": "before", "on": "create", "id": "p" });
    assert_eq!(
        w.fails(dunning::guard_plan, plan.clone())["error_id"],
        "invoicing.module_only"
    );
    assert!(dunning::guard_plan(&As(&w, true), &plan).is_ok());
}

#[test]
fn dunning_is_off_until_switched_on() {
    let w = World::new();
    let item = w.sent();
    w.set(&w.only(CONFIG), CONFIG, json!({ "dunningActive": false }));
    assert_eq!(w.morning("2027-03-01")["skipped"], "off");
    assert_eq!(w.state(&item)["why"], "off");
}

#[test]
fn a_fee_is_booked_as_a_claim_of_its_own_that_nobody_reminds() {
    let w = World::new();
    for s in w.all(STAGE) {
        w.set(&s, STAGE, json!({ "fee": eur("5.00") }));
    }
    let item = w.sent();
    assert_eq!(w.morning("2027-02-07")["written"], 1);
    let r = w.last_reminder(&item);
    let fee = first_end(&w.view(&r), "feeEntry").unwrap();
    assert_eq!(w.attr(&fee, ENTRY, "documentNumber"), "M-2027-0001");
    let fee_item = format!("item-{fee}");
    assert!(!has(&w.view(&fee_item), BILLING));
    w.pay(&fee_item, "0.00");
    assert!(
        !has(&w.view(&fee_item), SETTLE),
        "foreign items are left alone"
    );
    // paid before it went out: taken back, the fee is to be reversed
    w.pay(&item, "0.00");
    assert!(has(&w.view(&item), SETTLE));
    w.scheduled(dunning::settle);
    assert_eq!(w.attr(&r, REMINDER, "withdrawnBecause"), "paid");
    assert_eq!(w.attr(&r, REMINDER, "feeToReverse"), true);
    for t in [SETTLE, DISPATCHING, NEXT] {
        assert!(!has(&w.view(&item), t), "{t}");
    }
}

#[test]
fn without_an_account_for_fees_the_reminder_waits() {
    let w = World::new();
    for s in w.all(STAGE) {
        w.set(&s, STAGE, json!({ "fee": eur("5.00") }));
    }
    w.set("y27", YEAR, json!({ "status": "open" }));
    let item = w.sent();
    w.set("y27", YEAR, json!({ "status": "closed" }));
    assert_eq!(w.morning("2027-02-07")["held"], 1);
    assert_eq!(w.attr(&item, NEXT, "heldBecause"), "setup");
}

#[test]
fn a_paid_claim_comes_back_when_the_payment_is_returned() {
    let w = World::new();
    let item = w.sent();
    w.pay(&item, "0.00");
    assert!(!has(&w.view(&item), NEXT));
    // back before the schedule tidied up
    w.pay(&item, "100.00");
    w.scheduled(dunning::settle);
    assert!(!has(&w.view(&item), SETTLE));
    assert_eq!(w.next(&item), ("2027-02-07".into(), 1));
    w.pay(&item, "0.00");
    w.scheduled(dunning::settle);
    w.pay(&item, "100.00");
    w.scheduled(dunning::settle);
    assert_eq!(w.next(&item).1, 1);
    // an unsent invoice still goes out when paid
    let d = w.draft(&[("1", "10", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    let other = w.billing_of(&d);
    w.pay(&other, "0.00");
    w.scheduled(dunning::settle);
    assert!(has(&w.view(&other), DISPATCHING));
    w.run(billing::mark_sent, json!({ "id": other }));
    assert!(!has(&w.view(&other), DISPATCHING));
}

#[test]
fn a_block_holds_and_then_ends() {
    let w = World::new();
    let item = w.sent();
    w.attach(
        "erika",
        BLOCK,
        json!({ "blockReason": "ill", "blockedUntil": "2027-02-10" }),
    );
    w.attach(
        &item,
        BLOCK,
        json!({ "blockReason": "objection", "blockedUntil": "2027-02-08" }),
    );
    assert_eq!(w.morning("2027-02-07")["held"], 1);
    assert_eq!(w.state(&item)["state"], "blocked");
    assert_eq!(w.morning("2027-02-10")["held"], 1);
    assert_eq!(w.morning("2027-02-11")["written"], 1);
    assert!(!has(&w.view(&item), BLOCK));
}

#[test]
fn small_amounts_are_not_reminded() {
    let w = World::new();
    let item = w.sent();
    w.pay(&item, "0.99");
    assert_eq!(w.morning("2027-02-07")["held"], 1);
    assert_eq!(w.attr(&item, NEXT, "heldBecause"), "smallAmount");
    w.pay(&item, "1.00");
    assert_eq!(w.morning("2027-02-08")["written"], 1);
    assert_eq!(
        w.attr(&w.last_reminder(&item), REMINDER, "openAmount"),
        eur("1.00")
    );
}

#[test]
fn a_returned_invoice_stops_reminders_until_it_goes_out_again() {
    let w = World::new();
    let item = w.sent();
    w.morning("2027-02-07");
    let r = w.last_reminder(&item);
    w.run(billing::mark_returned, json!({ "id": item }));
    assert_eq!(w.attr(&r, REMINDER, "withdrawnBecause"), "invoiceReturned");
    assert!(!has(&w.view(&item), NEXT) && has(&w.view(&item), DISPATCHING));
    assert_eq!(
        w.fails(billing::mark_sent, json!({ "id": r }))["error_id"],
        "invoicing.wrong_state"
    );
    w.on("2027-02-20")
        .run(billing::mark_sent, json!({ "id": item }));
    assert_eq!(w.next(&item), ("2027-03-06".into(), 1)); // the days count from the new letter
}

#[test]
fn a_reminder_taken_back_by_hand_is_due_again() {
    let w = World::new();
    let item = w.sent();
    w.morning("2027-02-07");
    let r = w.last_reminder(&item);
    assert_eq!(
        w.fails(billing::withdraw_reminder, json!({ "id": r }))["error_id"],
        "invoicing.missing_parameter"
    );
    w.run(
        billing::withdraw_reminder,
        json!({ "id": r, "until": "2027-02-14" }),
    );
    assert_eq!(w.next(&item), ("2027-02-07".into(), 1));
    assert_eq!(w.morning("2027-02-14")["held"], 1);
    assert_eq!(w.morning("2027-02-15")["written"], 1);
}

#[test]
fn after_a_missed_instalment_the_stages_keep_their_distance() {
    let w = World::new();
    let item = w.sent();
    w.run(
        plan::agree,
        json!({ "id": item, "count": 1, "first": "2027-01-12" }),
    );
    assert_eq!(w.morning("2027-01-16")["written"], 1);
    let r = w.last_reminder(&item);
    w.run(billing::mark_sent, json!({ "id": r }));
    assert_eq!(w.next(&item), ("2027-01-30".into(), 2));
}

#[test]
fn an_invoice_sent_again_starts_the_days_anew() {
    let w = World::new();
    let item = w.sent();
    w.morning("2027-02-07");
    let r = w.last_reminder(&item);
    w.run(billing::mark_sent, json!({ "id": r }));
    w.on("2027-02-15")
        .run(billing::mark_returned, json!({ "id": item }));
    let e = w.fails(
        billing::mark_sent,
        json!({ "id": item, "date": "2027-01-09" }),
    );
    assert_eq!(e["error_id"], "invoicing.bad_date");
    w.on("2027-02-20")
        .run(billing::mark_sent, json!({ "id": item }));
    assert_eq!(w.next(&item), ("2027-03-06".into(), 2));
}

#[test]
fn an_item_that_cannot_be_read_does_not_stop_the_others() {
    let w = World::new();
    let (bad, good) = (w.sent(), w.sent());
    w.set(&bad, OPEN_ITEM, json!({ "openAmount": "?" }));
    let out = w.morning("2027-02-07");
    assert_eq!((&out["written"], &out["held"]), (&json!(1), &json!(1)));
    assert_eq!(w.attr(&bad, NEXT, "heldBecause"), "error");
    for i in [&bad, &good] {
        w.attach(i, SETTLE, json!({ "settledOn": "2027-02-07" }));
    }
    w.scheduled(dunning::settle);
    assert!(has(&w.view(&bad), SETTLE) && !has(&w.view(&good), SETTLE));
    assert_eq!(w.scheduled(dunning::settle)["settled"], 0);
    // readable again and paid on the same day: tidied up without waiting for tomorrow
    w.set(&bad, OPEN_ITEM, json!({ "openAmount": eur("100.00") }));
    w.pay(&bad, "0.00");
    w.scheduled(dunning::settle);
    assert!(!has(&w.view(&bad), SETTLE));
}

#[test]
fn only_the_module_runs_its_schedules() {
    let w = World::new();
    for op in [
        dunning::remind as fn(&dyn Host, &Value) -> Result<Value, String>,
        dunning::settle,
    ] {
        assert_eq!(w.fails(op, json!({}))["error_id"], "invoicing.not_allowed");
    }
}

#[test]
fn an_invoice_is_not_dated_ahead() {
    let w = World::new();
    let d = w.draft(&[("1", "5", "rev0")]);
    w.set(&d, INVOICE, json!({ "date": "2027-01-11" }));
    assert_eq!(
        w.fails(issue::issue, json!({ "id": d }))["error_id"],
        "invoicing.bad_date"
    );
}

#[test]
fn a_reminder_that_did_not_arrive_does_not_count() {
    let w = World::new();
    let item = w.sent();
    w.morning("2027-02-07");
    let r = w.last_reminder(&item);
    w.run(billing::mark_sent, json!({ "id": r }));
    w.run(billing::mark_returned, json!({ "id": r }));
    assert!(!has(&w.view(&item), NEXT) && has(&w.view(&item), DISPATCHING));
    w.on("2027-02-15")
        .run(billing::mark_sent, json!({ "id": r }));
    assert_eq!(w.next(&item), ("2027-03-01".into(), 2));
}

#[test]
fn instalments_rest_dunning_until_one_is_missed() {
    let w = World::new();
    let item = w.sent();
    w.morning("2027-02-07");
    let r = w.last_reminder(&item);
    let out = w.run(
        plan::agree,
        json!({ "id": item, "count": 3, "first": "2027-03-01" }),
    );
    let parts: Vec<&str> = out["instalments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["amount"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["33.33", "33.33", "33.34"]);
    assert_eq!(w.attr(&r, REMINDER, "withdrawnBecause"), "instalments");
    assert_eq!(w.morning("2027-03-01")["held"], 1);
    w.pay(&item, "66.67");
    assert_eq!(w.morning("2027-03-20")["held"], 1);
    // due on 1 April, three days of grace
    assert_eq!(w.morning("2027-04-04")["held"], 1);
    // payments are always confirmed up to the day before: the plan ends a day later, but it ends
    let until = |day: &str| *w.through.borrow_mut() = Some(day.into());
    until("2027-04-04");
    assert_eq!(w.on("2027-04-05").scheduled(dunning::remind)["held"], 1);
    assert_eq!(w.attr(&item, NEXT, "heldBecause"), "paymentsNotBooked");
    until("2027-04-05");
    assert_eq!(w.on("2027-04-06").scheduled(dunning::remind)["held"], 0);
    let p = w.only(PLAN);
    assert_eq!(w.attr(&p, PLAN, "endReason"), "missed");
    let again = w.last_reminder(&item);
    assert_eq!(w.attr(&again, REMINDER, "openAmount"), eur("66.67"));
    assert_eq!(w.attr(&again, REMINDER, "stage"), 1); // the first one never went out
}

#[test]
fn a_missed_instalment_counts_before_the_first_reminder_was_due() {
    let w = World::new();
    let item = w.sent();
    w.run(plan::agree, json!({ "id": item, "instalments": [{ "due": "2027-01-12", "amount": "50" }, { "due": "2027-06-01", "amount": "50.00" }] }));
    assert_eq!(w.morning("2027-01-16")["written"], 1);
}

#[test]
fn a_plan_paid_or_ended_by_hand() {
    let w = World::new();
    let item = w.sent();
    w.run(
        plan::agree,
        json!({ "id": item, "count": 1, "first": "2027-02-20" }),
    );
    assert_eq!(
        w.fails(
            plan::agree,
            json!({ "id": item, "count": 1, "first": "2027-02-20" })
        )["error_id"],
        "invoicing.wrong_state"
    );
    w.run(plan::end, json!({ "id": item }));
    assert_eq!(w.next(&item), ("2027-02-07".into(), 1));
    w.run(
        plan::agree,
        json!({ "id": item, "count": 1, "first": "2027-02-20" }),
    );
    w.pay(&item, "0.00");
    w.scheduled(dunning::settle);
    let reasons: Vec<Value> = w
        .all(PLAN)
        .iter()
        .map(|p| w.attr(p, PLAN, "endReason"))
        .collect();
    assert!(reasons.contains(&json!("ended")) && reasons.contains(&json!("paid")));
}

#[test]
fn bad_plans_are_refused() {
    let w = World::new();
    let item = w.sent();
    for p in [
        json!({ "count": 0, "first": "2027-02-01" }),
        json!({ "count": 2, "first": "2027-01-01" }),
        json!({ "count": 2, "first": "soon" }),
        json!({ "instalments": [] }),
        json!({ "instalments": [{ "due": "2027-02-01", "amount": "99.99" }] }),
        json!({ "instalments": [{ "due": "2027-02-01", "amount": "50" }, { "due": "2027-02-01", "amount": "50" }] }),
        json!({ "instalments": [{ "due": "2027-02-01", "amount": "150" }, { "due": "2027-02-02", "amount": "-50" }] }),
    ] {
        let mut q = p.clone();
        q["id"] = json!(item);
        assert_eq!(
            w.fails(plan::agree, q)["error_id"],
            "invoicing.bad_plan",
            "{p}"
        );
    }
    assert!(plan::monthly(5 * CENT, 6, "2027-01-01").is_none());
}

#[test]
fn an_older_claim_is_taken_over() {
    let w = World::new();
    w.put("old", OPEN_ITEM, json!({ "dueDate": "2026-11-01", "amount": eur("80.00"), "openAmount": eur("80.00"), "status": "open" }));
    w.link("accounting:OpenItem.debtor", "old", "erika");
    assert_eq!(
        w.fails(
            plan::agree,
            json!({ "id": "old", "count": 2, "first": "2027-02-01" })
        )["error_id"],
        "invoicing.not_billed"
    );
    assert_eq!(w.state("old")["state"], "notBilled");
    w.run(
        billing::take_over,
        json!({ "id": "old", "number": "2026/17", "sentOn": "2027-01-05", "stage": 1 }),
    );
    assert_eq!(w.next("old"), ("2027-01-19".into(), 2));
    assert_eq!(w.state("old")["number"], "2026/17");
    assert_eq!(
        w.fails(
            billing::take_over,
            json!({ "id": "old", "number": "x", "sentOn": "2027-01-05" })
        )["error_id"],
        "invoicing.wrong_state"
    );
}

#[test]
fn a_customer_group_sets_its_own_days_and_levels_need_no_gaps_closed() {
    let w = World::new();
    w.put("firms", GROUP, json!({ "name": "Firms", "paymentDays": 30, "way": "letter", "decideAfterDays": 7, "instalmentGraceDays": 5 }));
    w.put(
        "s",
        STAGE,
        json!({ "level": 5, "afterDays": 3, "fee": eur("0.00") }),
    );
    w.link("invoicing:Stage.stageGroup", "s", "firms");
    w.attach("erika", CUSTOMER, json!({}));
    w.link("invoicing:Customer.customerGroup", "erika", "firms");
    let item = w.sent();
    assert_eq!(w.next(&item), ("2027-02-12".into(), 1));
    w.morning("2027-02-12");
    let r = w.last_reminder(&item);
    w.run(billing::mark_sent, json!({ "id": r }));
    assert_eq!(w.next(&item), ("2027-02-19".into(), 2));
}

#[test]
fn a_run_takes_a_portion() {
    let w = World::new();
    for _ in 0..dunning::PORTION + 3 {
        w.sent();
    }
    assert_eq!(w.morning("2027-02-07")["written"], dunning::PORTION);
    assert_eq!(w.scheduled(dunning::remind)["written"], 3);
    assert_eq!(w.scheduled(dunning::remind)["written"], 0);
}

#[test]
fn a_run_stops_when_its_time_is_up_and_the_next_one_goes_on() {
    let w = World::new();
    for _ in 0..3 {
        w.sent();
    }
    assert_eq!(w.morning("2027-02-07")["written"], 3);
    w.on("2027-03-01").booked();
    for v in w.all(REMINDER) {
        w.run(billing::mark_sent, json!({ "id": v, "date": "2027-02-07" }));
    }
    let short = |host: &dyn Host, _: &Value| dunning::remind_within(host, Default::default());
    let written: Vec<_> = (0..4)
        .map(|_| w.scheduled(short)["written"].clone())
        .collect();
    assert_eq!(written, [1, 1, 1, 0].map(|n| json!(n)));
}

#[test]
fn what_the_module_writes_is_its_own() {
    let w = World::new();
    let hook = |on: &str, values: Value| json!({ "phase": "before", "on": on, "id": "x", "op": { "types": { INVOICE: values } } });
    for (on, v) in [
        ("create", json!({ "status": "issued" })),
        (
            "create",
            json!({ "status": "draft", "kind": "cancellation" }),
        ),
        ("update", json!({ "number": "R-1" })),
        ("update", json!({ "total": eur("1.00") })),
        ("freeze", json!({})),
        ("link", json!({})),
    ] {
        assert_eq!(
            w.fails(issue::guard_invoice, hook(on, v))["error_id"],
            "invoicing.module_only"
        );
        assert!(issue::guard_invoice(&As(&w, true), &hook(on, json!({ "number": "R-1" }))).is_ok());
    }
    w.run(
        issue::guard_invoice,
        hook(
            "update",
            json!({ "subject": "x", "number": null, "date": "2027-01-01" }),
        ),
    );
    let d = w.draft(&[("1", "5", "rev0")]);
    let delete = json!({ "phase": "before", "on": "delete", "id": d });
    w.run(issue::guard_invoice, delete.clone());
    w.run(issue::issue, json!({ "id": d }));
    assert_eq!(
        w.fails(issue::guard_invoice, delete)["error_id"],
        "invoicing.not_deletable"
    );
    let reminder = json!({ "phase": "before", "on": "delete", "id": "m" });
    assert_eq!(
        w.fails(dunning::guard_kept, reminder.clone())["error_id"],
        "invoicing.not_deletable"
    );
    assert!(dunning::guard_kept(&As(&w, true), &reminder).is_ok());
    assert_eq!(
        w.fails(billing::item_opened, json!({ "id": "x" }))["error_id"],
        "invoicing.hook_only"
    );
}

#[test]
fn a_copy_is_a_fresh_draft() {
    let w = World::new();
    let d = w.draft(&[("2", "5", "rev0"), ("1", "7", "rev19")]);
    w.set(&d, INVOICE, json!({ "subject": "Work" }));
    w.run(issue::issue, json!({ "id": d }));
    let c = w.run(issue::copy_as_draft, json!({ "id": d }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let v = w.view(&c);
    let p = part(&v, INVOICE).unwrap();
    assert_eq!(
        (&p["status"], &p["subject"]),
        (&json!("draft"), &json!("Work"))
    );
    assert!(!p.contains_key("number") && !p.contains_key("total") && !p.contains_key("date"));
    assert_eq!(
        w.run(issue::issue, json!({ "id": c }))["number"],
        "R-2027-0002"
    );
}

#[test]
fn setup_leaves_alone_what_exists() {
    let w = World::new();
    setup::setup(&As(&w, true), &json!({ "on": "upgrade" })).unwrap();
    assert_eq!(
        (w.all(CONFIG).len(), w.all(GROUP).len(), w.all(STAGE).len()),
        (1, 1, 2)
    );
}

#[test]
fn products_are_rounded_once() {
    let d = |s| parse_decimal(s).unwrap();
    assert_eq!(money::times(d("3"), d("33.335")), Some(d("100.01")));
    assert_eq!(money::times(d("-1"), d("0.005")), Some(d("-0.01")));
    assert_eq!(
        money::times(d("99999999999999999999"), d("99999999999999999999")),
        None
    );
}

#[test]
fn end_prices_are_paid_to_the_cent() {
    let w = World::new();
    w.put(
        "rev19b",
        ACCOUNT,
        json!({ "number": "8401", "kind": "revenue", "vatCategory": "S", "vatRate": "19" }),
    );
    let gross = |lines: &[(&str, &str, &str)]| {
        let d = w.draft(lines);
        for l in w.view(&d)["references"]["lines"].as_array().unwrap() {
            w.set(
                l.as_str().unwrap(),
                LINE,
                json!({ "priceIncludesTax": true }),
            );
        }
        d
    };
    let d = gross(&[("1", "15", "rev19")]);
    assert_eq!(w.run(issue::issue, json!({ "id": d }))["total"], "15.00");
    assert_eq!(
        (w.attr(&d, INVOICE, "net"), w.attr(&d, INVOICE, "tax")),
        (eur("12.61"), eur("2.39"))
    );
    // many small prices over two accounts: the sum stays, the entry balances
    let d = gross(&[
        ("7", "0.99", "rev19"),
        ("3", "0.05", "rev19b"),
        ("1", "15", "rev0"),
    ]);
    assert_eq!(w.run(issue::issue, json!({ "id": d }))["total"], "22.08");
    // a net and an end price at the same rate
    let d = gross(&[("1", "15", "rev19"), ("1", "120", "rev19")]);
    w.set(
        &format!("{d}l1"),
        LINE,
        json!({ "priceIncludesTax": false }),
    );
    assert_eq!(w.run(issue::issue, json!({ "id": d }))["total"], "157.80"); // 15.00 + 142.80
    for cents in 1..400i128 {
        let g = cents * CENT;
        let tax = money::vat_within(g, parse_decimal("19").unwrap()).unwrap();
        assert!(tax >= 0 && tax < g);
    }
}

#[test]
fn an_article_becomes_a_position() {
    let w = World::new();
    let d = w.draft(&[("1", "5", "rev19")]);
    let p = |article: &str, account: &str| json!({ "id": d, "article": article, "quantity": "4", "account": account });
    let out = w.run(articles::add_article, p("shirt", "rev19"));
    assert_eq!(out["position"], 2);
    let l = out["id"].as_str().unwrap();
    assert_eq!(w.attr(l, LINE, "description"), "Shirt");
    assert_eq!(w.attr(l, LINE, "priceIncludesTax"), true);
    for (article, account) in [
        ("old", "rev19"),
        ("set", "rev19"),
        ("shirt", "rev0"),
        ("shirt", "recv"),
    ] {
        let e = w.fails(articles::add_article, p(article, account));
        assert_eq!(
            e["error_id"], "invoicing.article_unfit",
            "{article} {account}"
        );
    }
    for quantity in [
        json!("0"),
        json!("-1"),
        json!("x"),
        json!(null),
        json!("0.1234567"),
    ] {
        let mut q = p("shirt", "rev19");
        q["quantity"] = quantity;
        assert_eq!(
            w.fails(articles::add_article, q)["error_id"],
            "invoicing.bad_quantity"
        );
    }
    // 5.00 + 0.95, and 4 shirts at 15.00 each; without `stock` nothing is handed out
    let out = w.run(issue::issue, json!({ "id": d }));
    assert_eq!(out["total"], "65.95");
    assert!(out["handOver"].is_null() && w.calls.borrow().is_empty());
    assert_eq!(
        w.fails(articles::add_article, p("shirt", "rev19"))["error_id"],
        "invoicing.already_issued"
    );
}

#[test]
fn goods_are_noted_or_handed_out_on_issue() {
    let w = World::new();
    w.stock.set(true);
    let goods = |lines: &[(&str, &str, &str)]| {
        let d = w.draft(lines);
        for l in w.view(&d)["references"]["lines"].as_array().unwrap() {
            w.set(l.as_str().unwrap(), LINE, json!({ "article": "shirt" }));
        }
        d
    };
    // two positions of one article, a deduction, and more decimals than stock counts
    let d = goods(&[
        ("3", "15", "rev0"),
        ("1.33333", "15", "rev0"),
        ("-1", "1", "rev0"),
    ]);
    w.run(issue::issue, json!({ "id": d }));
    let asked = w.calls.borrow_mut().pop().unwrap();
    assert_eq!(
        asked["lines"],
        json!([{ "article": "shirt", "quantity": "3.333" }])
    );
    assert!(asked["now"].is_null());
    // handed out already: from where is needed
    let d = goods(&[("4", "15", "rev0")]);
    w.set(&d, INVOICE, json!({ "handedOver": true }));
    assert_eq!(
        w.fails(issue::issue, json!({ "id": d }))["params"]["missing"],
        json!(["handedOverFrom"])
    );
    w.set(&d, INVOICE, json!({ "handedOverFrom": "shelf" }));
    assert_eq!(
        w.run(issue::issue, json!({ "id": d }))["handOver"]["handOver"],
        "h1"
    );
    let asked = w.calls.borrow_mut().pop().unwrap();
    assert_eq!(
        (&asked["now"], &asked["location"]),
        (&json!(true), &json!("shelf"))
    );
    // summed first, rounded once
    let d = goods(&[
        ("0.3333", "15", "rev0"),
        ("0.3333", "15", "rev0"),
        ("0.3334", "15", "rev0"),
    ]);
    w.run(issue::issue, json!({ "id": d }));
    assert_eq!(
        w.calls.borrow_mut().pop().unwrap()["lines"][0]["quantity"],
        "1.00"
    );
    // what `stock` refuses is told with the articles
    for article in ["gone", "twice"] {
        let d = goods(&[("1", "15", "rev0")]);
        let l = first_end(&w.view(&d), "lines").unwrap();
        w.set(&l, LINE, json!({ "article": article }));
        let e = issue::issue(&As(&w, false), &json!({ "id": d })).unwrap_err();
        let e: Value = serde_json::from_str(&e).unwrap();
        assert_eq!(e["error_id"], "invoicing.goods_refused");
        assert_eq!(e["params"]["articles"], json!([article]));
    }
    // positions without an article are nobody's goods
    let d = w.draft(&[("1", "5", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    assert!(w.calls.borrow().is_empty());
}

#[test]
fn a_company_is_invoiced_and_blocked_like_a_person() {
    let w = World::new();
    w.put("acme", COMPANY, json!({ "name": "Acme GmbH" }));
    w.attach("acme", DEBTOR, json!({ "contactName": "Kim Beispiel", "street": "Werk 3", "postcode": "10119", "city": "Berlin", "country": "DE", "email": "a@example.org" }));
    let d = w.draft_for("acme", &[("1", "100", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    assert_eq!(
        w.attr(&d, INVOICE, "buyerText"),
        "Acme GmbH\nKim Beispiel\nWerk 3\n10119 Berlin\nDE"
    );
    let item = w.billing_of(&d);
    w.run(billing::mark_sent, json!({ "id": item }));
    assert_eq!(w.state(&item)["debtor"], "Acme GmbH");
    w.attach(
        "acme",
        BLOCK,
        json!({ "blockReason": "x", "blockedUntil": "2027-02-20" }),
    );
    assert_eq!(w.morning("2027-02-10")["held"], 1);
    assert_eq!(w.attr(&item, NEXT, "heldBecause"), "blocked");
    assert_eq!(w.morning("2027-02-21")["written"], 1);
    // the billing name goes first
    w.set("acme", DEBTOR, json!({ "name": "Acme Einkauf" }));
    assert_eq!(w.state(&item)["debtor"], "Acme Einkauf");
}

fn position(text: &str, quantity: &str, price: &str, account: &str) -> Value {
    json!({ "description": text, "quantity": quantity, "unitPrice": price, "account": account })
}

#[test]
fn a_draft_is_written_changed_and_issued() {
    let w = World::new();
    let d = w.run(
        entry::write_draft,
        json!({ "customer": "erika", "serviceStart": "2027-01-01", "subject": " Chairs ", "intro": "",
            "lines": [position("Chair", "4", "100", "rev19"), position("Table", "1", "300", "rev19"), position("Fee", "1", "5", "rev0")] }),
    )["id"].as_str().unwrap().to_string();
    let lines = |d: &str| end_of(&As(&w, false), &w.view(d), d, "lines").unwrap();
    assert_eq!(w.attr(&d, INVOICE, "subject"), "Chairs");
    let empty = |k: &str| {
        part(&w.view(&d), INVOICE)
            .unwrap()
            .get(k)
            .is_none_or(Value::is_null)
    };
    assert!(empty("intro"));
    let old = lines(&d);
    // the second goes, the first changes, the third moves up and gets another account
    let line = |id: &str, mut l: Value| {
        l["id"] = json!(id);
        l
    };
    w.run(
        entry::write_draft,
        json!({ "id": d, "subject": "", "customer": "erika", "lines": [
            line(&old[0], position("Chair", "3", "100", "rev19")), line(&old[2], position("Fee", "1", "5", "rev19")),
            position("Work", "2.5", "40", "rev19")] }),
    );
    let new = lines(&d);
    assert_eq!((new.len(), new.contains(&old[1])), (3, false));
    assert_eq!(
        first_end(&w.view(&old[2]), "account").as_deref(),
        Some("rev19")
    );
    assert_eq!(w.attr(&old[2], LINE, "position"), 2);
    assert!(empty("subject"));
    assert_eq!(w.attr(&d, INVOICE, "serviceStart"), "2027-01-01");
    let e = w.fails(issue::issue, json!({ "id": d, "version": -1 }));
    assert_eq!(e["error_id"], "invoicing.draft_changed");
    let seen = w.view(&d)["_version"].clone();
    let r = w.run(issue::issue, json!({ "id": d, "version": seen }));
    assert_eq!(r["total"], "481.95"); // 405 net
    let e = w.fails(entry::write_draft, json!({ "id": d, "lines": [] }));
    assert_eq!(e["error_id"], "invoicing.already_issued");
}

#[test]
fn a_draft_names_the_position_that_is_wrong() {
    let w = World::new();
    let d = w.draft(&[("1", "5", "rev0")]);
    let other = w.draft(&[("1", "5", "rev0")]);
    let theirs = end_of(&As(&w, false), &w.view(&other), &other, "lines").unwrap()[0].clone();
    let good = position("Work", "1", "5", "rev0");
    for (k, v) in [
        ("description", " "),
        ("quantity", "one"),
        ("unitPrice", ""),
        ("account", ""),
        ("id", &theirs),
    ] {
        let mut bad = good.clone();
        bad[k] = json!(v);
        let e = w.fails(entry::write_draft, json!({ "id": d, "lines": [good, bad] }));
        assert_eq!(
            (&e["error_id"], &e["params"]["position"]),
            (&json!("invoicing.bad_line"), &json!(2)),
            "{k}"
        );
    }
    let e = w.fails(
        entry::write_draft,
        json!({ "id": d, "date": "2027-02-30", "lines": [good] }),
    );
    assert_eq!(e["error_id"], "invoicing.bad_date");
    let e = w.fails(
        entry::write_draft,
        json!({ "id": d, "subject": 7, "lines": [good] }),
    );
    assert_eq!(e["error_id"], "invoicing.bad_text");
    let mut fine = good.clone();
    fine["unitPrice"] = json!("1.2345678");
    let e = w.fails(entry::write_draft, json!({ "id": d, "lines": [fine] }));
    assert_eq!(e["error_id"], "invoicing.bad_line");
    w.set("rev0", ACCOUNT, json!({ "active": false }));
    let e = w.fails(issue::issue, json!({ "id": d }));
    assert_eq!(e["error_id"], "invoicing.bad_line");
}

#[test]
fn the_preview_adds_up_as_the_invoice_does() {
    let w = World::new();
    let mut gross = position("Ticket", "1", "15", "rev19");
    gross["priceIncludesTax"] = json!(true);
    let r = w.run(
        entry::preview,
        json!({ "lines": [position("Work", "3", "33.335", "rev19"), gross, position("Fee", "1", "20", "rev0")] }),
    );
    assert_eq!(r["amounts"], json!(["100.01", "15.00", "20.00"]));
    assert_eq!(
        (&r["net"], &r["tax"], &r["total"]),
        (&json!("132.62"), &json!("21.39"), &json!("154.01"))
    );
    assert_eq!(w.all(LINE).len(), 0);
}

#[test]
fn a_cancelled_invoice_is_taken_back_in_full() {
    let w = World::new();
    let d = w.draft(&[("2", "50", "rev19"), ("-1", "10", "rev19")]);
    assert_eq!(
        w.fails(cancel::cancel, json!({ "id": d, "reason": "x" }))["error_id"],
        "invoicing.not_cancellable"
    );
    w.run(issue::issue, json!({ "id": d }));
    let item = w.billing_of(&d);
    assert_eq!(
        w.fails(cancel::cancel, json!({ "id": d, "reason": " " }))["error_id"],
        "invoicing.missing_parameter"
    );
    w.issuer.set(false);
    assert_eq!(
        w.fails(cancel::cancel, json!({ "id": d, "reason": "x" }))["error_id"],
        "invoicing.not_allowed"
    );
    w.issuer.set(true);
    w.on("2027-01-12");
    let out = w.run(
        cancel::cancel,
        json!({ "id": d, "reason": "wrong quantity" }),
    );
    assert_eq!(
        (&out["number"], &out["send"]),
        (&json!("R-2027-0002"), &json!(false))
    );
    let c = out["cancellation"].as_str().unwrap();
    let v = w.view(c);
    assert_eq!(v["frozen"], true);
    let p = part(&v, INVOICE).unwrap();
    for (k, x) in [
        ("kind", json!("cancellation")),
        ("status", json!("issued")),
        ("date", json!("2027-01-12")),
        ("cancelReason", json!("wrong quantity")),
        ("net", eur("-90.00")),
        ("tax", eur("-17.10")),
        ("total", eur("-107.10")),
        ("buyerText", w.attr(&d, INVOICE, "buyerText")),
    ] {
        assert_eq!(p[k], x, "{k}");
    }
    assert_eq!(v["references"]["reverses"], json!([d]));
    let mut quantities: Vec<Value> = v["references"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| w.attr(l.as_str().unwrap(), LINE, "quantity"))
        .collect();
    quantities.sort_by_key(|q| q.as_str().unwrap().to_string());
    assert_eq!(quantities.len(), 2);
    assert!(quantities[0].as_str().unwrap().starts_with("-2"));
    assert!(quantities[1].as_str().unwrap().starts_with('1'));
    let entry = first_end(&v, "entry").unwrap();
    assert_eq!(w.attr(&entry, ENTRY, "documentNumber"), "R-2027-0002");
    assert_eq!(w.attr(&entry, ENTRY, "text"), "R-2027-0001: wrong quantity");
    // it never went out: nothing is left to send
    assert!(!has(&w.view(&item), DISPATCHING) && !has(&w.view(&item), NEXT));
    assert_eq!(w.state(&item)["state"], "cancelled");
    w.scheduled(dunning::settle);
    assert!(!has(&w.view(&item), SETTLE) && !has(&w.view(&item), DISPATCHING));
    for id in [d.as_str(), c] {
        assert_eq!(
            w.fails(cancel::cancel, json!({ "id": id, "reason": "x" }))["error_id"],
            "invoicing.not_cancellable"
        );
    }
    assert_eq!(
        w.fails(issue::copy_as_draft, json!({ "id": c }))["error_id"],
        "invoicing.not_an_invoice"
    );
    w.run(issue::copy_as_draft, json!({ "id": d }));
}

/// An invoice with a reminder that went out and one that did not, each with a fee.
fn reminded_twice(w: &World) -> (String, String, String, String) {
    for s in w.all(STAGE) {
        w.set(&s, STAGE, json!({ "fee": eur("5.00") }));
    }
    let item = w.sent();
    let invoice = first_end(&w.view(&item), "billedInvoice").unwrap();
    assert_eq!(w.morning("2027-02-07")["written"], 1);
    let first = w.last_reminder(&item);
    w.run(billing::mark_sent, json!({ "id": first }));
    assert_eq!(w.morning("2027-02-21")["written"], 1);
    let second = w.last_reminder(&item);
    (invoice, item, first, second)
}

#[test]
fn cancelling_ends_dunning_and_the_schedule_books_the_fees_back() {
    let w = World::new();
    let (invoice, item, first, second) = reminded_twice(&w);
    let out = w.run(cancel::cancel, json!({ "id": invoice, "reason": "left" }));
    assert_eq!(out["send"], true);
    assert_eq!(w.attr(&second, REMINDER, "withdrawnBecause"), "cancelled");
    let sent = w.view(&first);
    assert!(
        !part(&sent, REMINDER)
            .unwrap()
            .contains_key("withdrawnBecause")
    );
    assert_eq!(
        w.scheduled(cancel::reverse_fees),
        json!({ "reversed": 2, "waiting": 0 })
    );
    for r in [&first, &second] {
        assert!(w.attr(r, REMINDER, "feeToReverse").is_null());
        let fee = first_end(&w.view(r), "feeEntry").unwrap();
        assert!(first_end(&w.view(&fee), "reversedBy").is_some());
    }
    assert_eq!(w.scheduled(cancel::reverse_fees)["reversed"], 0);
    w.scheduled(dunning::settle);
    assert_eq!(w.morning("2027-06-01")["written"], 0);
    assert_eq!(
        w.run(billing::mark_returned, json!({ "id": item }))["changed"],
        false
    );
}

#[test]
fn fees_of_reminders_that_went_out_may_stay() {
    let w = World::new();
    let (invoice, _, first, second) = reminded_twice(&w);
    w.run(
        cancel::cancel,
        json!({ "id": invoice, "reason": "left", "fees": false }),
    );
    // a fee paid with a discount waits until that payment is reversed; the others do not
    let fee = first_end(&w.view(&second), "feeEntry").unwrap();
    let claim = w.view(&fee)["references"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|l| first_end(&w.view(l.as_str().unwrap()), "openItem"))
        .unwrap();
    w.put("bank-line", "accounting:JournalLine", json!({}));
    for (id, amount) in [("less", "1.00"), ("back", "-1.00")] {
        w.put(
            id,
            "accounting:Clearing",
            json!({ "amount": eur(amount), "kind": "discount" }),
        );
        w.link("accounting:Clearing.item", id, &claim);
        w.link("accounting:Clearing.by", id, "bank-line");
        if id == "less" {
            assert_eq!(
                w.scheduled(cancel::reverse_fees),
                json!({ "reversed": 0, "waiting": 1 })
            );
        }
    }
    // without an open year for today the fees wait, a drafted reversal is left to its author
    w.set("y27", YEAR, json!({ "status": "closed" }));
    assert_eq!(w.scheduled(cancel::reverse_fees)["skipped"], "fiscalYear");
    w.set("y27", YEAR, json!({ "status": "open" }));
    w.put("byhand", ENTRY, json!({ "status": "draft" }));
    w.link("accounting:JournalEntry.reverses", "byhand", &fee);
    assert_eq!(
        w.scheduled(cancel::reverse_fees),
        json!({ "reversed": 0, "waiting": 1 })
    );
    w.set("byhand", ENTRY, json!({ "status": "finalized" }));
    w.scheduled(cancel::reverse_fees);
    assert!(w.attr(&second, REMINDER, "feeToReverse").is_null());
    let sent = first_end(&w.view(&first), "feeEntry").unwrap();
    assert!(first_end(&w.view(&sent), "reversedBy").is_none());
}

#[test]
fn a_booking_reversed_in_accounting_ends_dunning_too() {
    let w = World::new();
    let item = w.sent();
    let invoice = first_end(&w.view(&item), "billedInvoice").unwrap();
    let entry = first_end(&w.view(&invoice), "entry").unwrap();
    w.run(
        plan::agree,
        json!({ "id": item, "count": 2, "first": "2027-02-01" }),
    );
    w.reverse(&json!({ "id": entry })).unwrap();
    w.scheduled(dunning::settle);
    assert_eq!(w.attr(&w.only(PLAN), PLAN, "endReason"), "cancelled");
    // the credit was used up and the claim lives again: still nobody is reminded
    w.pay(&item, "40.00");
    w.scheduled(dunning::settle);
    assert!(!has(&w.view(&item), NEXT));
    assert_eq!(w.state(&item)["state"], "cancelled");
    assert_eq!(
        w.fails(
            plan::agree,
            json!({ "id": item, "count": 2, "first": "2027-02-01" })
        )["error_id"],
        "invoicing.wrong_state"
    );
}

#[test]
fn goods_not_handed_out_yet_are_dropped() {
    let w = World::new();
    w.stock.set(true);
    let d = w.draft(&[("3", "15", "rev0")]);
    let l = first_end(&w.view(&d), "lines").unwrap();
    w.set(&l, LINE, json!({ "article": "shirt" }));
    w.run(issue::issue, json!({ "id": d }));
    let out = w.run(cancel::cancel, json!({ "id": d, "reason": "x" }));
    assert_eq!(out["handOver"]["cancelled"], 1);
    assert_eq!(w.calls.borrow().last().unwrap(), &json!({ "concerns": d }));
}

#[test]
fn a_long_invoice_is_taken_back_by_sums() {
    let w = World::new();
    let mut lines = vec![("3", "33.335", "rev19"); 40];
    lines.extend(vec![("1", "20", "rev0"); 30]);
    let d = w.draft(&lines);
    let l = first_end(&w.view(&d), "lines").unwrap();
    w.set(&l, LINE, json!({ "priceIncludesTax": true }));
    w.run(issue::issue, json!({ "id": d }));
    let out = w.run(cancel::cancel, json!({ "id": d, "reason": "x" }));
    let c = w.view(out["cancellation"].as_str().unwrap());
    let written: Vec<_> = c["references"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            let v = w.view(l.as_str().unwrap());
            let mut p = part(&v, LINE).unwrap().clone();
            assert_eq!(p["description"], "R-2027-0001");
            assert_eq!(p["quantity"], "-1");
            p.insert("quantity".into(), json!("1"));
            (0, p, first_end(&v, "account").unwrap())
        })
        .collect();
    assert_eq!(written.len(), 3);
    let sums = issue::sums(&As(&w, true), &written).unwrap();
    assert_eq!(w.attr(&d, INVOICE, "net"), money::money(sums.net, "EUR"));
    assert_eq!(w.attr(&d, INVOICE, "tax"), money::money(sums.tax, "EUR"));
}

#[test]
fn a_claim_taken_over_under_an_invoice_keeps_it_from_being_cancelled() {
    let w = World::new();
    let first = w.sent();
    let invoice = first_end(&w.view(&first), "billedInvoice").unwrap();
    let other = w.sent();
    w.link("invoicing:Billing.billedInvoice", &other, &invoice);
    let refused = json!({ "id": invoice, "reason": "x" });
    assert_eq!(
        w.fails(cancel::cancel, refused)["error_id"],
        "invoicing.not_cancellable"
    );
    // and nothing is taken over under a cancelled one
    let d = w.draft(&[("1", "10", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    w.run(cancel::cancel, json!({ "id": d, "reason": "x" }));
    w.put("old", OPEN_ITEM, json!({ "dueDate": "2027-01-01", "amount": eur("9.00"), "openAmount": eur("9.00"), "status": "open" }));
    assert_eq!(
        w.fails(
            billing::take_over,
            json!({ "id": "old", "sentOn": "2027-01-01", "invoice": d })
        )["error_id"],
        "invoicing.wrong_state"
    );
}

impl World {
    /// A draft another module prepared: a claim of `total` and credit lines.
    fn waiting(&self, id: &str, total: &str, credits: &[(&str, &str)]) {
        self.put(id, ENTRY, json!({ "status": "draft", "invoiceState": "pending", "documentNumber": id,
            "documentDate": "2027-01-02", "postingDate": "2027-01-02", "text": "Fee 2027", "serviceStart": "2027-01-01", "serviceEnd": "2027-12-31" }));
        self.link("accounting:JournalEntry.debtor", id, "erika");
        let all = [(total, "recv", "debit")]
            .into_iter()
            .chain(credits.iter().map(|(v, a)| (*v, *a, "credit")));
        for (i, (v, a, side)) in all.enumerate() {
            let l = format!("{id}_{i}");
            self.put(&l, ENTRY_LINE, json!({ "side": side, "amount": eur(v) }));
            self.link("accounting:JournalLine.entry", &l, id);
            self.link("accounting:JournalLine.account", &l, a);
        }
    }
}

#[test]
fn prepared_entries_get_their_invoices() {
    let w = World::new();
    w.waiting("fee", "120.00", &[("120.00", "rev0")]);
    // an end price of 15.00 is booked with 2.39 VAT; from the net it would be 2.40
    w.waiting("shirt", "15.00", &[("12.61", "rev19"), ("2.39", "vat19")]);
    w.set("shirt", ENTRY, json!({ "dueDate": "2027-03-31" }));
    let out = w.run(
        run::issue_waiting,
        json!({ "ids": ["fee", "shirt", "fee"], "date": "2027-01-09" }),
    );
    assert_eq!(out["issued"].as_array().unwrap().len(), 2, "{out}");
    let invoice = out["issued"][0]["invoice"].as_str().unwrap();
    let v = w.view(invoice);
    assert_eq!(v["frozen"], true);
    for (k, x) in [
        ("number", json!("R-2027-0001")),
        ("status", json!("issued")),
        ("date", json!("2027-01-09")),
        ("dueDate", json!("2027-01-23")),
        ("subject", json!("Fee 2027")),
        ("serviceEnd", json!("2027-12-31")),
        ("total", eur("120.00")),
    ] {
        assert_eq!(part(&v, INVOICE).unwrap()[k], x, "{k}");
    }
    for (k, x) in [
        ("documentNumber", "R-2027-0001"),
        ("documentDate", "2027-01-09"),
        ("postingDate", "2027-01-02"),
        ("dueDate", "2027-01-23"),
        ("invoiceState", "issued"),
        ("status", "finalized"),
    ] {
        assert_eq!(w.attr("fee", ENTRY, k), x, "{k}");
    }
    let item = w.billing_of(invoice);
    assert!(has(&w.view(&item), DISPATCHING));
    let shirt = out["issued"][1]["invoice"].as_str().unwrap();
    assert_eq!(w.attr(shirt, INVOICE, "tax"), eur("2.39"));
    assert_eq!(w.attr(shirt, INVOICE, "net"), eur("12.61"));
    assert_eq!(w.attr(shirt, INVOICE, "dueDate"), "2027-03-31");
    let again = w.run(run::issue_waiting, json!({ "ids": ["fee"] }));
    assert_eq!(again["skipped"][0]["why"], json!(["notWaiting"]));
}

#[test]
fn a_prepared_entry_that_does_not_fit_goes_on_waiting() {
    let w = World::new();
    w.waiting("elsewhere", "1.00", &[("1.00", "rev0")]);
    w.waiting("tax", "15.00", &[("12.50", "rev19"), ("2.50", "vat19")]);
    w.waiting("norevenue", "5.00", &[("5.00", "vat19")]);
    // the right amount, but on an account that is not the one for VAT
    w.put(
        "deposits",
        ACCOUNT,
        json!({ "number": "1732", "kind": "liability" }),
    );
    w.waiting(
        "deposit",
        "119.00",
        &[("100.00", "rev19"), ("19.00", "deposits")],
    );
    w.waiting("backwards", "5.00", &[("5.00", "rev0")]);
    w.waiting("todo", "5.00", &[("5.00", "rev0")]);
    w.attach("todo", "tasks:Open", json!({}));
    w.waiting("todoline", "5.00", &[("5.00", "rev0")]);
    w.attach("todoline_1", "tasks:Open", json!({}));
    w.set("backwards", ENTRY, json!({ "serviceEnd": "2026-12-31" }));
    w.waiting("bare", "5.00", &[("5.00", "rev0")]);
    w.set(
        "bare",
        ENTRY,
        json!({ "text": null, "serviceStart": null, "serviceEnd": null }),
    );
    w.set("erika", DEBTOR, json!({ "city": null }));
    let before = w.objects.borrow().clone();
    let out = w.run(
        run::issue_waiting,
        json!({ "ids": ["elsewhere", "tax", "norevenue", "gone", "bare", "deposit", "backwards", "todo", "todoline"] }),
    );
    let why: Vec<&Value> = out["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["why"])
        .collect();
    assert_eq!(
        json!(why),
        json!([
            ["notAllowed"],
            ["booking"],
            ["booking"],
            ["unreadable"],
            ["customer.city", "serviceStart", "text"],
            ["booking"],
            ["customer.city", "servicePeriod"],
            ["openTask"],
            ["openTask"]
        ])
    );
    assert_eq!(before, *w.objects.borrow());
    // who may write no invoice at all is told nothing about the customer
    w.author.set(false);
    assert_eq!(
        w.fails(run::issue_waiting, json!({ "ids": ["bare"] }))["error_id"],
        "invoicing.not_allowed"
    );
    w.author.set(true);
    w.set("erika", DEBTOR, json!({ "city": "Berlin" }));
    w.waiting("good", "5.00", &[("5.00", "rev0")]);
    w.issuer.set(false);
    // the stand-in keeps what was written before a refusal, the kernel does not
    let e = run::issue_waiting(&As(&w, false), &json!({ "ids": ["good"] })).unwrap_err();
    assert!(e.contains("invoicing.not_allowed"));
    assert_eq!(w.attr("good", ENTRY, "status"), "draft");
    assert_eq!(
        w.fails(run::issue_waiting, json!({}))["error_id"],
        "invoicing.missing_parameter"
    );
}

#[test]
fn many_prepared_entries_are_issued_in_portions() {
    let w = World::new();
    let ids: Vec<String> = (0..11).map(|i| format!("fee{i:02}")).collect();
    for id in &ids {
        w.waiting(id, "10.00", &[("10.00", "rev0")]);
    }
    let out = w.run(run::issue_waiting, json!({ "ids": ids }));
    assert_eq!(out["issued"].as_array().unwrap().len(), 8);
    assert_eq!(out["left"], json!(ids[8..]));
    let out = w.run(run::issue_waiting, json!({ "ids": out["left"] }));
    assert_eq!(out["issued"][2]["number"], "R-2027-0011");
}

#[test]
fn the_vat_stands_at_the_line_and_the_line_counts() {
    let w = World::new();
    w.set(
        "rev0",
        ACCOUNT,
        json!({ "exemptionReason": "small business" }),
    );
    let d = w.draft(&[("1", "100", "rev19"), ("1", "5", "rev19")]);
    w.run(issue::issue, json!({ "id": d }));
    let at = |account: &str| {
        w.all(ENTRY_LINE)
            .iter()
            .map(|l| w.view(l))
            .find(|v| first_end(v, "account").as_deref() == Some(account))
            .map(|v| part(&v, ENTRY_LINE).unwrap().clone())
            .unwrap()
    };
    assert_eq!(at("rev19")["taxCategory"], "S");
    assert_eq!(at("rev19")["taxRate"], w.attr("rev19", ACCOUNT, "vatRate"));
    assert!(at("vat19").get("taxCategory").is_none());
    let position = json!({ "quantity": "1", "unitPrice": "5" });
    let positions = [(1, position.as_object().unwrap().clone(), "rev0".into())];
    let sums = issue::sums(&As(&w, true), &positions).unwrap();
    assert_eq!(sums.vat["rev0"]["exemptionReason"], "small business");
    // the account says 19 % today, the line was prepared without VAT
    w.waiting("old", "50.00", &[("50.00", "rev19")]);
    let refused = w.run(run::issue_waiting, json!({ "ids": ["old"] }));
    assert_eq!(refused["skipped"][0]["why"], json!(["booking"]));
    for (vat, why) in [
        (json!({ "taxRate": "7" }), "booking"),
        (json!({ "taxCategory": "S", "taxRate": "101" }), "booking"),
        // the account has another category, so its reason would not count
        (
            json!({ "taxCategory": "E", "taxRate": null }),
            "exemptionReason",
        ),
    ] {
        w.set("old_1", ENTRY_LINE, vat);
        let out = w.run(run::issue_waiting, json!({ "ids": ["old"] }));
        assert_eq!(out["skipped"][0]["why"], json!([why]));
    }
    w.set("old_1", ENTRY_LINE, json!({ "exemptionReason": "club" }));
    let done = w.run(run::issue_waiting, json!({ "ids": ["old"] }));
    assert_eq!(done["issued"].as_array().unwrap().len(), 1, "{done}");
    // a line that says nothing gets the VAT of its account
    w.waiting("fee", "5.00", &[("5.00", "rev0")]);
    w.run(run::issue_waiting, json!({ "ids": ["fee"] }));
    assert_eq!(
        w.attr("fee_1", ENTRY_LINE, "exemptionReason"),
        "small business"
    );
}

#[test]
fn nobody_is_reminded_before_the_payments_of_the_due_day_are_booked() {
    let w = World::new();
    for s in w.all(STAGE) {
        w.set(&s, STAGE, json!({ "afterDays": 0 }));
    }
    let item = w.sent();
    assert_eq!(w.next(&item), ("2027-01-26".into(), 1)); // due on 24 January
}

/// Runs the schedule until nothing is left; answers what was asked for and put off.
fn write_letters(w: &World) -> (u64, u64) {
    let (mut requested, mut held) = (0, 0);
    loop {
        let out = w.scheduled(letters::letters);
        if out["templates"].is_number() {
            continue;
        }
        let n = |k: &str| out[k].as_u64().unwrap();
        if n("requested") + n("held") == 0 {
            return (requested, held);
        }
        requested += n("requested");
        held += n("held");
    }
}

/// The document of a letter: its kind, template and data.
fn paper(w: &World, of: &str) -> Value {
    let id = first_end(&w.view(of), "papers").unwrap_or_else(|| panic!("no document of {of}"));
    part(&w.view(&id), letters::PAPER).cloned().unwrap().into()
}

fn number(v: &Value) -> i128 {
    money::parse_value(v).unwrap()
}

/// Lines and VAT add up to the total, as the engine of `tpl` works it out, and the VAT of a rate lies at
/// most a cent from what it computes.
fn adds_up(w: &World, invoice: &str) -> Value {
    let data = paper(w, invoice)["data"].clone();
    let mut bases: BTreeMap<String, i128> = BTreeMap::new();
    for l in data["lines"].as_array().unwrap() {
        assert!(number(&l["unitPrice"]) >= 0, "{l}");
        *bases
            .entry(format!("{} {}", l["vatCategory"], l["vatRate"]))
            .or_default() += money::times(number(&l["quantity"]), number(&l["unitPrice"])).unwrap();
    }
    let taxes = data["totals"]["taxes"].as_array().unwrap();
    assert_eq!(taxes.len(), bases.len());
    let mut total = 0;
    for t in taxes {
        let base = bases[&format!("{} {}", t["category"], t["rate"])];
        let tax = number(&t["amount"]);
        assert!(
            (tax - money::vat(base, number(&t["rate"])).unwrap()).abs() <= money::CENT,
            "{t} of {base}"
        );
        total += base + tax;
    }
    assert_eq!(
        money::parse_money(&w.attr(invoice, INVOICE, "total"))
            .unwrap()
            .0,
        total
    );
    data
}

#[test]
fn templates_are_brought_once() {
    let w = World::new();
    assert_eq!(w.scheduled(letters::letters)["templates"], 3, "made");
    assert_eq!(w.scheduled(letters::letters)["templates"], 3, "published");
    assert_eq!(w.scheduled(letters::letters)["requested"], 0);
    assert_eq!(w.all(letters::TEMPLATE).len(), 3);
}

#[test]
fn each_letter_gets_one_document() {
    let w = World::new();
    let d = w.draft(&[("2", "50", "rev19")]);
    assert_eq!(write_letters(&w), (0, 0), "a draft");
    w.run(issue::issue, json!({ "id": d }));
    assert_eq!(write_letters(&w), (1, 0));
    assert_eq!(write_letters(&w), (0, 0));
    assert_eq!(paper(&w, &d)["letterKind"], "invoice");
    let data = adds_up(&w, &d);
    assert_eq!(data["seller"]["taxNumber"], "27/1");
    assert_eq!(data["buyer"]["name"], "Erika Muster");
    assert_eq!(data["buyerText"], "Erika Muster\nAllee 2\n10117 Berlin");
    assert_eq!(data["invoice"]["type"], "380");
    assert_eq!(data["invoice"]["number"], w.attr(&d, INVOICE, "number"));

    // the cancellation says the same amounts as a credit note
    w.run(cancel::cancel, json!({ "id": d, "reason": "wrong" }));
    assert_eq!(write_letters(&w), (1, 0));
    let c = first_end(&w.view(&d), "reversedBy").unwrap();
    let p = paper(&w, &c);
    assert_eq!(p["letterKind"], "cancellation");
    assert_eq!(p["data"]["invoice"]["type"], "381");
    assert_eq!(
        p["data"]["cancels"]["number"],
        w.attr(&d, INVOICE, "number")
    );
    assert_eq!(p["data"]["lines"], data["lines"]);
}

#[test]
fn the_electronic_invoice_says_what_was_booked() {
    let w = World::new();
    // 7 % on the same VAT account as 19 %
    w.put(
        "rev7",
        ACCOUNT,
        json!({ "number": "8300", "kind": "revenue", "vatCategory": "S", "vatRate": "7.00" }),
    );
    w.put("tax7", TAX_ACCOUNT, json!({ "rate": "7" }));
    w.link("invoicing:TaxAccount.taxBookedOn", "tax7", "vat19");
    let mut all = vec![];
    for (lines, ends) in [
        (
            vec![
                ("1", "10", "rev19"),
                ("1", "5", "rev19"),
                ("1", "-1", "rev19"),
            ],
            3,
        ),
        (
            vec![
                ("1", "9.99", "rev19"),
                ("3", "1.99", "rev7"),
                ("1", "20", "rev0"),
            ],
            2,
        ),
        (
            vec![
                ("1", "15", "rev19"),
                ("2.5", "33.335", "rev19"),
                ("7", "0.333", "rev7"),
            ],
            1,
        ),
        (vec![("1", "0.03", "rev19"), ("1", "1", "rev0")], 1),
    ] {
        let d = w.draft(&lines);
        for i in 0..ends {
            w.set(
                &format!("{d}l{i}"),
                LINE,
                json!({ "priceIncludesTax": true }),
            );
        }
        w.run(issue::issue, json!({ "id": d }));
        all.push(d);
    }
    assert_eq!(
        write_letters(&w),
        (4, 0),
        "{:?}",
        w.all(letters::HELD)
            .iter()
            .map(|h| w.view(h))
            .collect::<Vec<_>>()
    );
    for d in &all {
        adds_up(&w, d);
    }
    let data = adds_up(&w, &all[0]);
    assert_eq!(number(&data["positions"][0]["total"]), number(&json!("10")));
    assert_eq!(
        adds_up(&w, &all[1])["invoice"]["exemptionReasons"]["E"],
        "club"
    );
}

#[test]
fn issuing_asks_for_what_the_electronic_invoice_needs() {
    let w = World::new();
    w.set("iss", ISSUER, json!({ "registration": null }));
    w.set("rev0", ACCOUNT, json!({ "exemptionReason": null }));
    let d = w.draft(&[("1", "10", "rev0")]);
    let e = w.fails(issue::issue, json!({ "id": d }));
    assert_eq!(
        e["params"]["missing"],
        json!(["exemptionReason", "issuer.sellerId"])
    );
    w.set("iss", ISSUER, json!({ "sellerId": "4711" }));
    w.set(
        "rev0",
        ACCOUNT,
        json!({ "exemptionReason": "x", "vatCategory": "AE" }),
    );
    let e = w.fails(issue::issue, json!({ "id": d }));
    assert_eq!(e["params"]["missing"], json!(["customer.vatId"]));
}

#[test]
fn a_letter_that_cannot_be_written_waits_and_holds_up_none() {
    let w = World::new();
    let item = w.sent();
    w.morning("2027-02-07");
    let r = w.last_reminder(&item);
    // more than one run takes, all of them wrong
    let mut wrong = vec![first_end(&w.view(&item), "billedInvoice").unwrap()];
    for _ in 0..12 {
        let d = w.draft(&[("1", "10", "rev0")]);
        w.run(issue::issue, json!({ "id": d }));
        wrong.push(d);
    }
    for d in &wrong {
        w.set(d, INVOICE, json!({ "total": eur("7.00") }));
    }
    let good = w.draft(&[("1", "10", "rev0")]);
    w.run(issue::issue, json!({ "id": good }));
    assert_eq!(write_letters(&w), (2, 13));
    paper(&w, &good);
    assert_eq!(paper(&w, &r)["data"]["reminder"]["hasFee"], false);
    let hold = w.all(letters::HELD)[0].clone();
    assert!(
        w.attr(&hold, letters::HELD, "heldReason")
            .as_str()
            .unwrap()
            .contains("add up")
    );
    // the next day once more
    for d in &wrong[1..] {
        w.set(d, INVOICE, json!({ "total": eur("10.00") }));
    }
    w.on("2027-02-08");
    assert_eq!(write_letters(&w), (12, 1));
    let open = |h: &String| !w.attr(h, letters::HELD, "heldOn").is_null();
    assert_eq!(w.all(letters::HELD).iter().filter(|h| open(h)).count(), 1);
}

#[test]
fn a_reminder_claims_open_fees_of_earlier_ones() {
    let w = World::new();
    for s in w.all(STAGE) {
        w.set(&s, STAGE, json!({ "fee": eur("2.50") }));
    }
    let item = w.sent();
    w.morning("2027-02-07");
    let first = w.last_reminder(&item);
    w.run(billing::mark_sent, json!({ "id": first }));
    w.morning("2027-02-21");
    let second = w.last_reminder(&item);
    assert_ne!(first, second);
    write_letters(&w);
    let r = paper(&w, &second)["data"]["reminder"].clone();
    assert_eq!(number(&r["earlierFees"]), number(&json!("2.5")));
    assert_eq!(number(&r["total"]), number(&json!("105")));
}

#[test]
fn a_retired_template_puts_its_letters_off() {
    let w = World::new();
    write_letters(&w);
    for t in w.all(letters::TEMPLATE) {
        w.attach(&t, "tpl:Retired", json!({}));
    }
    let d = w.draft(&[("1", "10", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    assert_eq!(write_letters(&w), (0, 1));
}

#[test]
fn a_debt_of_ours_is_not_taken_over() {
    let w = World::new();
    w.put("owed", OPEN_ITEM, json!({ "dueDate": "2027-01-01", "amount": eur("10.00"), "openAmount": eur("10.00"), "status": "open", "direction": "payable" }));
    let p = json!({ "id": "owed", "sentOn": "2027-01-02", "number": "A-1" });
    assert_eq!(
        w.fails(billing::take_over, p.clone())["error_id"],
        "invoicing.wrong_state"
    );
    w.set("owed", OPEN_ITEM, json!({ "direction": "receivable" }));
    w.run(billing::take_over, p);
}

#[test]
fn an_older_invoice_without_what_the_form_needs_is_put_off() {
    let w = World::new();
    let d = w.draft(&[("1", "10", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    w.set("iss", ISSUER, json!({ "registration": null }));
    assert_eq!(write_letters(&w), (0, 1));
    let h = w.only(letters::HELD);
    let why = w.attr(&h, letters::HELD, "heldReason");
    assert!(why.as_str().unwrap().contains("identifier"), "{why}");
}

#[test]
fn lines_on_one_account_have_one_vat() {
    let w = World::new();
    // the same VAT, said once at the line and once by the account
    w.waiting("same", "10.00", &[("4.00", "rev0"), ("6.00", "rev0")]);
    w.set(
        "same_1",
        ENTRY_LINE,
        json!({ "taxCategory": "E", "exemptionReason": "club" }),
    );
    w.waiting("two", "10.00", &[("4.00", "rev0"), ("6.00", "rev0")]);
    w.set("two_1", ENTRY_LINE, json!({ "taxCategory": "Z" }));
    let out = w.run(run::issue_waiting, json!({ "ids": ["same", "two"] }));
    assert_eq!(out["issued"][0]["id"], "same", "{out}");
    assert_eq!(out["skipped"], json!([{ "id": "two", "why": ["booking"] }]));
}

/// Sending is set up: the module `mail`, a mailbox and the right to send from it.
fn mailing() -> World {
    let w = World::new();
    w.mail.set(true);
    w.put(
        "box",
        "mail:Mailbox",
        json!({ "smtpServer": "smtp.example.org", "account": "kasse@example.org" }),
    );
    w.attach("box", "dms:Channel", json!({ "state": "active" }));
    w.objects.borrow_mut().get_mut("box").unwrap()["references"]["room"] = json!(["room-mail"]);
    w.set(&w.only(CONFIG), CONFIG, json!({ "mailbox": "box" }));
    w
}

/// The note about the one letter of an invoice or reminder.
fn mail_of(w: &World, about: &str) -> String {
    let paper = first_end(&w.view(about), "papers").expect("no document");
    first_end(&w.view(&paper), "mails").expect("no note")
}

fn mail_state(w: &World, about: &str) -> (String, Option<String>) {
    let m = mail_of(w, about);
    let of = |k: &str| w.attr(&m, dispatch::MAIL, k).as_str().map(String::from);
    (of("mailState").unwrap(), of("mailProblem"))
}

/// What the drone of `mail` reports.
fn outcome(w: &World, about: &str, log: Value) {
    let mail = w.attr(&mail_of(w, about), dispatch::MAIL, "mail");
    w.set(mail.as_str().unwrap(), "mail:SendLog", log);
}

fn issued(w: &World) -> String {
    let d = w.draft(&[("1", "100", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    write_letters(w);
    d
}

#[test]
fn an_invoice_goes_out_by_mail_and_dunning_starts() {
    let w = mailing();
    let d = issued(&w);
    let item = w.billing_of(&d);
    assert_eq!(w.scheduled(dispatch::dispatch)["queued"], 1);
    let call = w.calls.borrow()[0].clone();
    assert_eq!(call["items"][0]["to"], json!(["e@example.org"]));
    assert_eq!(call["items"][0]["subject"], "Rechnung R-2027-0001");
    let body = call["items"][0]["parts"]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        body.contains("R-2027-0001 vom 10.01.2027") && body.contains("TSV"),
        "{body}"
    );
    // still on its way: nothing is said about the invoice
    assert_eq!(w.scheduled(dispatch::dispatch)["queued"], 0);
    assert!(text(part(&w.view(&item), BILLING).unwrap(), "sentOn").is_none());
    outcome(&w, &d, json!({ "outcome": "sent" }));
    assert_eq!(w.on("2027-01-11").scheduled(dispatch::dispatch)["sent"], 1);
    assert_eq!(w.attr(&item, BILLING, "sentOn"), "2027-01-11");
    assert!(!has(&w.view(&item), DISPATCHING) && has(&w.view(&item), NEXT));
    assert_eq!(w.calls.borrow().len(), 1);
}

#[test]
fn a_bounce_stops_dunning_until_it_is_sent_again() {
    let w = mailing();
    let d = issued(&w);
    let item = w.billing_of(&d);
    w.scheduled(dispatch::dispatch);
    let note = mail_of(&w, &d);
    let e = w.fails(dispatch::send_again, json!({ "id": note }));
    assert_eq!(e["error_id"], "invoicing.wrong_state");
    outcome(&w, &d, json!({ "outcome": "sent" }));
    w.scheduled(dispatch::dispatch);
    outcome(&w, &d, json!({ "bounces": 1 }));
    // looked at once a day
    assert_eq!(w.scheduled(dispatch::dispatch)["returned"], 0);
    assert_eq!(
        w.on("2027-01-12").scheduled(dispatch::dispatch)["returned"],
        1
    );
    assert_eq!(w.attr(&item, BILLING, "invoiceReturnedOn"), "2027-01-12");
    assert!(w.attr(&item, BILLING, "sentOn").is_null() && !has(&w.view(&item), NEXT));
    w.set("erika", DEBTOR, json!({ "email": "new@example.org" }));
    w.run(dispatch::send_again, json!({ "id": note }));
    assert_eq!(w.scheduled(dispatch::dispatch)["queued"], 1);
    assert_eq!(
        w.calls.borrow()[1]["items"][0]["to"],
        json!(["new@example.org"])
    );
    outcome(&w, &d, json!({ "outcome": "sent" }));
    w.scheduled(dispatch::dispatch);
    assert_eq!(w.attr(&item, BILLING, "sentOn"), "2027-01-12");
    assert!(has(&w.view(&item), NEXT));
}

#[test]
fn what_cannot_go_by_mail_is_left_to_a_person() {
    let w = mailing();
    let a = issued(&w);
    w.set("erika", DEBTOR, json!({ "email": null }));
    w.scheduled(dispatch::dispatch);
    assert_eq!(
        mail_state(&w, &a),
        ("byHand".into(), Some("noAddress".into()))
    );
    w.run(billing::mark_sent, json!({ "id": w.billing_of(&a) }));
    assert_eq!(mail_state(&w, &a), ("posted".into(), None));
    w.set("erika", DEBTOR, json!({ "email": "refused@example.org" }));
    let b = issued(&w);
    assert_eq!(w.scheduled(dispatch::dispatch)["failed"], 1);
    assert_eq!(
        mail_state(&w, &b),
        ("failed".into(), Some("mail.bad_address".into()))
    );
    w.attach("erika", CUSTOMER, json!({ "way": "letter" }));
    let c = issued(&w);
    w.scheduled(dispatch::dispatch);
    assert_eq!(mail_state(&w, &c), ("byHand".into(), Some("letter".into())));
}

#[test]
fn letters_from_before_the_mailbox_stay_where_they_are() {
    let w = mailing();
    w.set(&w.only(CONFIG), CONFIG, json!({ "mailbox": null }));
    issued(&w);
    assert_eq!(w.scheduled(dispatch::dispatch)["off"], "off");
    w.set(&w.only(CONFIG), CONFIG, json!({ "mailbox": "box" }));
    let out = w.scheduled(dispatch::dispatch);
    assert_eq!(
        (out["queued"].clone(), w.calls.borrow().len()),
        (json!(0), 0)
    );
    w.mail.set(false);
    assert_eq!(w.scheduled(dispatch::dispatch)["off"], "module");
}

#[test]
fn a_reminder_paid_or_blocked_meanwhile_does_not_go_out() {
    for blocked in [false, true] {
        let w = mailing();
        let item = w.sent();
        w.morning("2027-02-20");
        let r = w.last_reminder(&item);
        write_letters(&w);
        if blocked {
            w.attach(
                &item,
                BLOCK,
                json!({ "blockReason": "talks", "blockedUntil": "2027-03-01" }),
            );
        } else {
            w.pay(&item, "0.00");
        }
        w.scheduled(dispatch::dispatch);
        assert_eq!(
            mail_state(&w, &r),
            ("dropped".into(), Some("withdrawn".into()))
        );
        let why = if blocked { "byHand" } else { "paid" };
        assert_eq!(w.attr(&r, REMINDER, "withdrawnBecause"), why);
        assert!(w.calls.borrow().is_empty());
    }
}

#[test]
fn a_reminder_that_went_out_by_mail_starts_the_next_stage() {
    let w = mailing();
    let item = w.sent();
    w.morning("2027-02-20");
    let r = w.last_reminder(&item);
    write_letters(&w);
    w.scheduled(dispatch::dispatch);
    outcome(&w, &r, json!({ "outcome": "sent" }));
    w.scheduled(dispatch::dispatch);
    assert_eq!(w.attr(&r, REMINDER, "sentOn"), "2027-02-20");
    assert_eq!(w.next(&item), ("2027-03-06".into(), 2));
}

#[test]
fn an_invoice_goes_out_before_its_cancellation() {
    for _ in 0..3 {
        let w = mailing();
        let d = issued(&w);
        w.run(cancel::cancel, json!({ "id": d, "reason": "wrong" }));
        write_letters(&w);
        assert_eq!(w.scheduled(dispatch::dispatch)["queued"], 2);
        let of = |i: usize| w.calls.borrow()[i]["items"][0]["subject"].to_string();
        assert!(of(0).contains("Rechnung R-2027-0001") && of(1).contains("Stornorechnung"));
    }
}

#[test]
fn a_mailbox_out_of_use_or_a_large_document_holds_up_nothing() {
    let w = mailing();
    let d = issued(&w);
    w.scheduled(dispatch::dispatch);
    w.set("box", "dms:Channel", json!({ "state": "retired" }));
    let later = issued(&w);
    // the one handed over is followed all the same
    outcome(
        &w,
        &d,
        json!({ "outcome": "sent", "bounceUntil": "2027-01-17T10:00:00Z" }),
    );
    let out = w.scheduled(dispatch::dispatch);
    assert_eq!(
        (&out["off"], &out["sent"], &out["queued"]),
        (&json!("retired"), &json!(1), &json!(0))
    );
    assert_eq!(
        w.attr(&mail_of(&w, &d), dispatch::MAIL, "watchUntil"),
        "2027-01-17"
    );
    // a channel the module may not read is not there for it
    w.objects.borrow_mut().get_mut("box").unwrap()["parts"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["type"] != "dms:Channel");
    assert_eq!(w.scheduled(dispatch::dispatch)["off"], "channel");
    w.attach("box", "dms:Channel", json!({ "state": "active" }));
    let paper = first_end(&w.view(&later), "papers").unwrap();
    w.objects.borrow_mut().get_mut(&paper).unwrap()["content"] = json!({ "size": 9_000_000 });
    assert_eq!(w.scheduled(dispatch::dispatch)["failed"], 1);
    assert_eq!(mail_state(&w, &later).1.as_deref(), Some("tooLarge"));
}

#[test]
fn a_note_is_closed_by_whoever_posted_the_letter() {
    let w = mailing();
    w.attach("erika", CUSTOMER, json!({ "way": "letter" }));
    let d = issued(&w);
    w.scheduled(dispatch::dispatch);
    let note = mail_of(&w, &d);
    w.run(billing::mark_sent, json!({ "id": note }));
    assert_eq!(w.attr(&w.billing_of(&d), BILLING, "sentOn"), "2027-01-10");
    assert_eq!(mail_state(&w, &d).0, "posted");
    let e = w.fails(billing::mark_sent, json!({ "id": note }));
    assert_eq!(e["error_id"], "invoicing.wrong_state");
    // a cancellation has no claim
    w.run(cancel::cancel, json!({ "id": d, "reason": "wrong" }));
    write_letters(&w);
    w.scheduled(dispatch::dispatch);
    let c = first_end(&w.view(&d), "reversedBy").unwrap();
    w.run(billing::mark_sent, json!({ "id": mail_of(&w, &c) }));
    assert_eq!(mail_state(&w, &c).0, "posted");
}

#[test]
fn a_note_about_a_letter_put_off_is_closed_not_deleted() {
    let w = World::new();
    let d = w.draft(&[("1", "10", "rev0")]);
    w.run(issue::issue, json!({ "id": d }));
    w.set("iss", ISSUER, json!({ "registration": null }));
    assert_eq!(write_letters(&w), (0, 1));
    w.attach(&w.only(letters::HELD), "tasks:Task", json!({}));
    w.set("iss", ISSUER, json!({ "registration": "VR 1" }));
    w.on("2027-01-11");
    assert_eq!(write_letters(&w), (1, 0));
    let h = w.only(letters::HELD);
    assert!(w.attr(&h, letters::HELD, "heldOn").is_null());
    assert!(first_end(&w.view(&d), "letterHolds").is_none() && has(&w.view(&h), "tasks:Task"));
}
