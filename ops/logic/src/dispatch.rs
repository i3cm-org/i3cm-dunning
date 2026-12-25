//! Sending letters by mail. The module `mail` sends them; this one hands a finished document over,
//! asks what became of it and brings dunning in line. Without `mail`, or without a mailbox in the
//! configuration, nothing is sent and a clerk says what went out (`markSent`).

use serde_json::{Value, json};
use std::time::Instant;

use crate::billing::{came_back, went_out};
use crate::dunning::BUDGET;
use crate::letters::PAPER;
use crate::state::{State, group_of, write};
use crate::{
    CONFIG, DEBTOR, Host, INVOICE, ISSUER, REMINDER, clerk_only, config, dates, end_of, error,
    find, first_end, int, local, module_only, module_room, needs, part, text,
};

pub const MAIL: &str = "invoicing:LetterMail";
const LOG: &str = "mail:SendLog";
/// Letters handed over in one run at most.
const PORTION: usize = 5;
/// Days a sent mail is looked at once a day for a bounce, unless `mail` says how long it waits for one.
const WATCH_DAYS: i64 = 30;
/// The largest document handed over, in bytes; `mail` takes about 2 MB in base64.
const LARGEST: u64 = 1_500_000;

/// The mailbox of the configuration, if there is one.
pub fn mailbox(sys: &dyn Host) -> Result<Option<String>, String> {
    let c = config(sys)?;
    Ok(c.as_ref()
        .and_then(|c| text(part(c, CONFIG)?, "mailbox"))
        .map(String::from))
}

/// The mailbox to send from, or what is still to be set up. A refused call of `mail` would take back
/// the whole run, so this is asked first.
fn ready(sys: &dyn Host) -> Result<Result<String, &'static str>, String> {
    let all = sys.modules()?;
    let mut all = all.as_array().into_iter().flatten();
    if !all.any(|m| m["name"] == "mail" && m["active"] == true) {
        return Ok(Err("module"));
    }
    let Some(id) = mailbox(sys)? else {
        return Ok(Err("off"));
    };
    if !sys.may(&id, "read")? {
        return Ok(Err("mailbox"));
    }
    let view = sys.get(&id)?;
    let Some(m) = part(&view, "mail:Mailbox") else {
        return Ok(Err("mailbox"));
    };
    let allowed = match first_end(&view, "room") {
        Some(room) => {
            sys.may(&room, "create@mail:SendRight")? && sys.may(&room, "create@mail:Mail")?
        }
        None => false,
    };
    let from = ["sendFrom", "smtpAccount", "account"]
        .iter()
        .find_map(|k| text(m, k));
    // every mailbox is a channel; where that part is missing here, this account may not read it, and
    // `mail` would refuse a retired mailbox in the middle of the run
    let channel = part(&view, "dms:Channel");
    Ok(if !allowed {
        Err("right")
    } else if channel.is_none() {
        Err("channel")
    } else if channel.and_then(|c| text(c, "state")) == Some("retired") {
        Err("retired")
    } else if text(m, "smtpServer").is_none() {
        Err("smtp")
    } else if !from.is_some_and(address) {
        Err("sender")
    } else {
        Ok(id)
    })
}

/// Does `mail` take this as an address?
fn address(a: &str) -> bool {
    let bad = |c: char| !c.is_ascii_graphic() || "<>,;:\"()[]\\".contains(c);
    a.split_once('@')
        .is_some_and(|(l, d)| !l.is_empty() && !d.is_empty() && !d.contains('@'))
        && !a.contains(bad)
}

/// A letter and what it is about.
struct Letter {
    paper: String,
    kind: String,
    /// The invoice, cancellation or reminder.
    about: String,
    number: String,
    date: String,
    /// The claim; a cancellation has none, nor an invoice without a receivable.
    state: Option<State>,
    debtor: Option<String>,
}

impl Letter {
    fn load(sys: &dyn Host, paper: &str) -> Result<Option<Letter>, String> {
        let view = sys.get(paper)?;
        let (Some(p), Some(about)) = (
            part(&view, PAPER),
            first_end(&view, "paperInvoice").or(first_end(&view, "paperReminder")),
        ) else {
            return Ok(None);
        };
        let kind = text(p, "letterKind").unwrap_or("invoice").to_string();
        let of = sys.get(&about)?;
        let (t, day, item) = match kind.as_str() {
            "reminder" => (REMINDER, "createdOn", first_end(&of, "item")),
            "cancellation" => (INVOICE, "date", None),
            _ => (INVOICE, "date", first_end(&of, "billings")),
        };
        let Some(a) = part(&of, t) else {
            return Ok(None);
        };
        let state = match item {
            Some(i) => Some(State::load_billed(sys, &i)?),
            None => None,
        };
        let debtor = first_end(&of, "customer").or(state.as_ref().and_then(|s| s.debtor.clone()));
        Ok(Some(Letter {
            paper: paper.into(),
            number: text(a, "number").unwrap_or_default().into(),
            date: text(a, day).unwrap_or_default().into(),
            kind,
            about,
            state,
            debtor,
        }))
    }

    fn reminder(&self) -> Option<&str> {
        (self.kind == "reminder").then_some(self.about.as_str())
    }

    /// Went out already, by whatever way?
    fn is_out(&self) -> bool {
        let Some(s) = &self.state else { return false };
        match self.reminder() {
            Some(r) => s.reminders.iter().any(|l| l.id == r && l.sent.is_some()),
            None => s.sent.is_some(),
        }
    }

    fn withdrawn(&self) -> bool {
        let of = self.state.iter().flat_map(|s| &s.reminders);
        self.reminder()
            .is_some_and(|r| of.into_iter().any(|l| l.id == r && l.withdrawn))
    }

    /// Subject and text of the mail.
    fn cover(&self, issuer: &str) -> (String, String) {
        let day = match self.date.split('-').collect::<Vec<_>>()[..] {
            [y, m, d] => format!("{d}.{m}.{y}"),
            _ => self.date.clone(),
        };
        let (name, the) = match self.kind.as_str() {
            "reminder" => ("Mahnung", "unsere Mahnung"),
            "cancellation" => ("Stornorechnung", "unsere Stornorechnung"),
            _ => ("Rechnung", "unsere Rechnung"),
        };
        let number = &self.number;
        (
            format!("{name} {number}"),
            format!(
                "Guten Tag,\n\nanbei erhalten Sie {the} {number} vom {day}.\n\nMit freundlichen Grüßen\n{issuer}\n"
            ),
        )
    }
}

/// What is noted about a letter: a new note, or a change of the one it has.
fn note(room: &str, paper: &str, old: Option<&str>, values: Value) -> Vec<Value> {
    match old {
        Some(id) => vec![json!({ "op": "update", "id": id, "types": { MAIL: values } })],
        None => {
            let name = local("mail", paper);
            vec![
                json!({ "op": "create", "ref": name, "room": room, "types": { MAIL: values } }),
                json!({ "op": "link", "reference": "invoicing:LetterMail.mailedPaper", "from": name, "to": paper }),
            ]
        }
    }
}

/// Hands one letter over. Answers what was noted: `queued`, `failed`, `byHand` or `dropped`.
fn hand_over(
    sys: &dyn Host,
    room: &str,
    mailbox: &str,
    today: &str,
    paper: &str,
    old: Option<&str>,
) -> Result<&'static str, String> {
    let round = match old {
        Some(id) => part(&sys.get(id)?, MAIL)
            .and_then(|p| int(p, "round"))
            .unwrap_or(1),
        None => 1,
    };
    let mut values = json!({ "handedOn": today, "round": round, "mail": null, "mailedTo": null,
        "mailProblem": null, "checkedOn": null, "watchUntil": null });
    let mut ops = vec![];
    let mut done = |state: &'static str, problem: Option<&str>, mut ops: Vec<Value>| {
        values["mailState"] = json!(state);
        values["mailProblem"] = json!(problem);
        ops.extend(note(room, paper, old, values.clone()));
        write(sys, ops).map(|_| state)
    };
    let Some(mut letter) = Letter::load(sys, paper)? else {
        return done("dropped", Some("unreadable"), ops);
    };
    if letter.withdrawn() {
        return done("dropped", Some("withdrawn"), ops);
    }
    // the first time only: a clerk may ask for another copy
    if old.is_none() && letter.is_out() {
        return done("dropped", Some("sentAlready"), ops);
    }
    // is the reminder still right? What was paid or cancelled `settle` takes back a little later
    if letter.kind == "reminder"
        && !letter.is_out()
        && let Some(s) = &mut letter.state
    {
        let why = if s.reversed {
            Some("cancelled")
        } else if s.cleared {
            Some("paid")
        } else if s.blocked(today) || s.outside {
            Some("byHand")
        } else {
            None
        };
        if let Some(why) = why {
            ops.extend(s.withdraw_pending(why));
            ops.extend(s.reconcile(today));
            return done("dropped", Some("withdrawn"), ops);
        }
    }
    let customer = match &letter.debtor {
        Some(d) => sys.get(d)?,
        None => return done("byHand", Some("noAddress"), ops),
    };
    if group_of(sys, Some(&customer))?.way != "mail" {
        return done("byHand", Some("letter"), ops);
    }
    let to = part(&customer, DEBTOR).and_then(|d| text(d, "email"));
    let Some(to) = to.filter(|a| address(a)) else {
        return done("byHand", Some("noAddress"), ops);
    };
    // too large a call would be refused as a whole, and with it every run
    if sys.get(paper)?["content"]["size"]
        .as_u64()
        .is_some_and(|s| s > LARGEST)
    {
        return done("failed", Some("tooLarge"), ops);
    }
    let issuer = match find(sys, ISSUER, None, 1)?.first() {
        Some(i) => part(&sys.get(i)?, ISSUER)
            .and_then(|p| text(p, "name"))
            .unwrap_or_default()
            .to_string(),
        None => String::new(),
    };
    let (subject, body) = letter.cover(&issuer);
    // the key keeps `mail` from sending the same round twice
    let out = sys.call("mail:sendRendered", &json!({ "mailbox": mailbox, "attachments": [letter.paper],
        "items": [{ "key": format!("invoicing:{paper}:{round}"), "to": [to], "subject": subject, "parts": { "text": body } }] }))?;
    let result = &out["results"][0];
    match result["id"].as_str() {
        Some(mail) => {
            let values = json!({ "handedOn": today, "round": round, "mail": mail, "mailedTo": to,
                "mailProblem": null, "checkedOn": null, "watchUntil": null, "mailState": "queued" });
            write(sys, note(room, paper, old, values))?;
            Ok("queued")
        }
        None => done(
            "failed",
            Some(result["error"]["error_id"].as_str().unwrap_or("mail")),
            ops,
        ),
    }
}

/// Asks `mail` what became of a letter; answers what changed. `sure`: the module may read the mailbox, so a
/// mail it cannot read is gone.
fn follow(
    sys: &dyn Host,
    id: &str,
    today: &str,
    sure: bool,
) -> Result<Option<&'static str>, String> {
    let view = sys.get(id)?;
    let Some(p) = part(&view, MAIL) else {
        return Ok(None);
    };
    let waiting = text(p, "mailState") == Some("queued");
    let set = |v: Value| json!({ "op": "update", "id": id, "types": { MAIL: v } });
    let looked = |ops: Vec<Value>| write(sys, ops).map(|_| None);
    let mail = match text(p, "mail") {
        // deleted, or no longer to be read: nothing more will be heard of it
        Some(m) if sys.may(m, "read")? => sys.get(m)?,
        _ if !sure => return Ok(None),
        _ if waiting => {
            write(
                sys,
                vec![set(
                    json!({ "mailState": "failed", "mailProblem": "mailGone" }),
                )],
            )?;
            return Ok(Some("failed"));
        }
        _ => return looked(vec![set(json!({ "watchUntil": null }))]),
    };
    let log = part(&mail, LOG).cloned().unwrap_or_default();
    let bounced =
        int(&log, "bounces").unwrap_or(0) > 0 || log.get("bouncedAll") == Some(&json!(true));
    let outcome = text(&log, "outcome");
    let until = match text(&log, "bounceUntil").and_then(|d| d.get(..10)) {
        Some(d) => d.to_string(),
        None => dates::add(today, WATCH_DAYS),
    };
    if waiting && !matches!(outcome, Some("sent" | "failed" | "withdrawn")) {
        return Ok(None);
    }
    if waiting && outcome != Some("sent") {
        // still not out: the claim keeps waiting for its letter
        write(
            sys,
            vec![set(
                json!({ "mailState": "failed", "mailProblem": outcome }),
            )],
        )?;
        return Ok(Some("failed"));
    }
    if !waiting && !bounced {
        return looked(vec![set(json!({ "checkedOn": today }))]);
    }
    let letter = match first_end(&view, "mailedPaper") {
        Some(paper) => Letter::load(sys, &paper)?,
        None => None,
    };
    let mut ops = vec![];
    if let Some(Letter {
        kind,
        about,
        state: Some(s),
        ..
    }) = &letter
    {
        let mut s = s.clone();
        let reminder = (kind == "reminder").then_some(about.as_str());
        let open = letter
            .as_ref()
            .is_some_and(|l| !l.is_out() && !l.withdrawn());
        if waiting && open {
            ops.extend(went_out(&mut s, reminder, today));
        }
        // of a paid or cancelled claim nothing follows
        if bounced && !s.cleared && !s.reversed && !letter.as_ref().is_some_and(|l| l.withdrawn()) {
            ops.extend(came_back(&mut s, reminder, today));
        }
        if !ops.is_empty() {
            ops.extend(s.reconcile(today));
        }
    }
    let (state, values) = if bounced {
        (
            "returned",
            json!({ "mailState": "returned", "mailProblem": "bounced" }),
        )
    } else {
        (
            "sent",
            json!({ "mailState": "sent", "checkedOn": today, "watchUntil": until }),
        )
    };
    ops.push(set(values));
    write(sys, ops)?;
    Ok(Some(state))
}

/// Schedule `dispatch`: asks what became of the letters handed over, then hands over the next ones.
/// Answers how many came to which state, or as `off` what is still to be set up.
pub fn dispatch(host: &dyn Host, _params: &Value) -> Result<Value, String> {
    let started = Instant::now();
    let sys = host.system()?;
    let sys = sys.as_ref();
    module_only(host, sys)?;
    let ready = ready(sys)?;
    if ready == Err("module") {
        return Ok(json!({ "off": "module" }));
    }
    let today = sys.today()?;
    let mut out =
        json!({ "sent": 0, "returned": 0, "queued": 0, "failed": 0, "byHand": 0, "dropped": 0 });
    let mut count = |k: &str| out[k] = json!(out[k].as_u64().unwrap_or(0) + 1);
    // new letters first in half the time, so that neither waits for the other for good
    if let Ok(mailbox) = &ready {
        let room = module_room(sys)?;
        for (i, (paper, old)) in next_letters(sys)?.iter().enumerate() {
            if i > 0 && started.elapsed() >= BUDGET / 2 {
                break;
            }
            count(hand_over(
                sys,
                &room,
                mailbox,
                &today,
                paper,
                old.as_deref(),
            )?);
        }
    }
    // also while no more is sent: what was handed over still goes out
    let watched = "mailState = 'sent' and watchUntil >= today() and checkedOn < today()";
    for which in ["mailState = 'queued'", watched] {
        for id in find(sys, MAIL, Some(which), 200)? {
            if started.elapsed() >= BUDGET {
                break;
            }
            if let Some(k) = follow(sys, &id, &today, ready.is_ok())? {
                count(k);
            }
        }
    }
    if let Err(why) = ready {
        out["off"] = json!(why);
    }
    Ok(out)
}

/// The next letters to hand over, each with its note if there is one.
fn next_letters(sys: &dyn Host) -> Result<Vec<(String, Option<String>)>, String> {
    let mut work: Vec<(String, Option<String>)> = vec![];
    for id in find(sys, MAIL, Some("mailState = 'again'"), PORTION)? {
        if let Some(paper) = first_end(&sys.get(&id)?, "mailedPaper") {
            work.push((paper, Some(id)));
        }
    }
    for paper in find(sys, "dms:Document", Some("@invoicing:toMail"), PORTION)? {
        // an invoice goes out before its cancellation, if its document is there
        let view = sys.get(&paper)?;
        let cancelled = match first_end(&view, "paperInvoice") {
            Some(i) => first_end(&sys.get(&i)?, "reverses"),
            None => None,
        };
        if let Some(invoice) = cancelled {
            for p in end_of(sys, &sys.get(&invoice)?, &invoice, "papers")? {
                let v = sys.get(&p)?;
                let made =
                    part(&v, "tpl:Generated").is_some_and(|g| text(g, "generatedAt").is_some());
                let by_mail =
                    part(&v, PAPER).is_some_and(|x| x.get("byMail") == Some(&json!(true)));
                if made && by_mail && first_end(&v, "mails").is_none() {
                    work.push((p, None));
                }
            }
        }
        work.push((paper, None));
    }
    let mut seen = std::collections::BTreeSet::new();
    work.retain(|(p, _)| seen.insert(p.clone()));
    work.truncate(PORTION);
    Ok(work)
}

/// Operation `sendAgain` (`{id}`; a document of a letter, or its note `LetterMail`): send it by mail
/// again, for example to an address that was put right.
pub fn send_again(host: &dyn Host, params: &Value) -> Result<Value, String> {
    let id = needs(params, "id")?;
    let view = host.get(id)?;
    clerk_only(host)?;
    let sys = host.system()?;
    let sys = sys.as_ref();
    let refuse = |why: &str| {
        Err(error(
            "invoicing.wrong_state",
            409,
            why,
            "Look at the state of the letter first.",
            json!({ "id": id }),
        ))
    };
    let (paper, old) = if part(&view, MAIL).is_some() {
        (first_end(&view, "mailedPaper"), Some(id.to_string()))
    } else if part(&view, PAPER).is_some() {
        (
            Some(id.to_string()),
            end_of(sys, &sys.get(id)?, id, "mails")?.first().cloned(),
        )
    } else {
        (None, None)
    };
    let Some(paper) = paper else {
        return refuse("this is no letter");
    };
    if Letter::load(sys, &paper)?.is_none_or(|l| l.withdrawn()) {
        return refuse("the reminder was taken back");
    }
    if let Err(why) = ready(sys)? {
        return Err(error(
            "invoicing.mail_not_ready",
            409,
            "letters cannot be sent by mail",
            "Ask an administrator to set up the mailbox.",
            json!({ "reason": why }),
        ));
    }
    let round = match &old {
        Some(o) => {
            let v = sys.get(o)?;
            let p = part(&v, MAIL).cloned().unwrap_or_default();
            if matches!(text(&p, "mailState"), Some("queued" | "again")) {
                return refuse("the letter is on its way already");
            }
            int(&p, "round").unwrap_or(1) + 1
        }
        None => 1,
    };
    let today = sys.today()?;
    let values =
        json!({ "mailState": "again", "round": round, "handedOn": today, "mailProblem": null });
    write(
        sys,
        note(&module_room(sys)?, &paper, old.as_deref(), values),
    )?;
    Ok(json!({ "id": paper, "round": round }))
}

/// `markSent` for a note about a letter: the claim or reminder it is about, or `None` if nothing follows from
/// it (a cancellation, a claim that is no more) and only the note was closed.
pub fn note_posted(sys: &dyn Host, note: &str) -> Result<Option<String>, String> {
    let view = sys.get(note)?;
    let state = part(&view, MAIL).and_then(|p| text(p, "mailState"));
    if !matches!(state, Some("byHand" | "failed" | "returned" | "again")) {
        return Err(error(
            "invoicing.wrong_state",
            409,
            "the letter does not wait for a person",
            "Look at the state of the letter first.",
            json!({ "id": note }),
        ));
    }
    let letter = match first_end(&view, "mailedPaper") {
        Some(p) => Letter::load(sys, &p)?,
        None => None,
    };
    let mut to = "posted";
    if let Some(l) = &letter {
        if l.withdrawn() {
            to = "dropped";
        } else if let Some(s) = l.state.as_ref().filter(|_| !l.is_out()) {
            return Ok(Some(l.reminder().unwrap_or(&s.item).to_string()));
        }
    }
    write(
        sys,
        vec![
            json!({ "op": "update", "id": note, "types": { MAIL: { "mailState": to, "mailProblem": null } } }),
        ],
    )?;
    Ok(None)
}

/// A clerk said that a letter went out: it no longer waits in the list of those to be sent by hand.
pub fn posted(sys: &dyn Host, about: &str) -> Result<Vec<Value>, String> {
    let mut ops = vec![];
    for paper in end_of(sys, &sys.get(about)?, about, "papers")? {
        for id in end_of(sys, &sys.get(&paper)?, &paper, "mails")? {
            let v = sys.get(&id)?;
            let state = part(&v, MAIL).and_then(|p| text(p, "mailState"));
            if matches!(state, Some("byHand" | "failed" | "returned" | "again")) {
                ops.push(json!({ "op": "update", "id": id, "types": { MAIL: { "mailState": "posted", "mailProblem": null } } }));
            }
        }
    }
    Ok(ops)
}
