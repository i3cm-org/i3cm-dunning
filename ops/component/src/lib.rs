//! The invoicing module's code as a WebAssembly component (world `i3cm:module`): dispatches
//! operations and hooks by name to `invoicing-logic`, with the kernel's connection as host.

wit_bindgen::generate!({ path: "../wit", world: "module" });

use invoicing_logic::{
    Host, articles, billing, cancel, dispatch, dunning, entry, error, issue, letters, plan, run,
    setup,
};
use serde_json::{Value, json};
use std::borrow::Borrow;

struct Invoicing;

/// The kernel's connection of the call, or one acting as the module's account.
struct Kernel<C: Borrow<Connection>>(C);

fn parse(text: Result<String, String>) -> Result<Value, String> {
    serde_json::from_str(&text?).map_err(|e| e.to_string())
}

impl<C: Borrow<Connection>> Host for Kernel<C> {
    fn get(&self, id: &str) -> Result<Value, String> {
        parse(self.0.borrow().get(id))
    }
    fn ends(&self, id: &str, end: &str, offset: u32, limit: u32) -> Result<Vec<String>, String> {
        let v = parse(self.0.borrow().ends(id, end, offset, limit))?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(String::from))
            .collect())
    }
    fn order(&self, ops: &Value) -> Result<Value, String> {
        parse(self.0.borrow().order(&ops.to_string()))
    }
    fn may(&self, id: &str, art: &str) -> Result<bool, String> {
        self.0.borrow().may(id, art, None)
    }
    fn query(&self, t: &str, filter: &Value) -> Result<Value, String> {
        parse(self.0.borrow().query(t, &filter.to_string()))
    }
    fn rooms(&self) -> Result<Value, String> {
        parse(self.0.borrow().rooms())
    }
    fn call(&self, op: &str, params: &Value) -> Result<Value, String> {
        parse(self.0.borrow().call(op, &params.to_string()))
    }
    fn upload(&self, data: &[u8]) -> Result<String, String> {
        self.0.borrow().put_upload(data)
    }
    fn modules(&self) -> Result<Value, String> {
        parse(self.0.borrow().modules())
    }
    fn me(&self) -> String {
        self.0.borrow().me()
    }
    fn today(&self) -> Result<String, String> {
        parse(self.0.borrow().tenant_time("{}"))?["today"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| "tenant-time gave no day".into())
    }
    fn system(&self) -> Result<Box<dyn Host + '_>, String> {
        Ok(Box::new(Kernel(self.0.borrow().impersonate("system")?)))
    }
}

impl Guest for Invoicing {
    fn run(conn: &Connection, op: String, params: String) -> Result<String, String> {
        let p: Value = serde_json::from_str(&params).unwrap_or(Value::Null);
        let host = Kernel(conn);
        let out = match op.as_str() {
            "issue" => issue::issue(&host, &p),
            "preview" => entry::preview(&host, &p),
            "writeDraft" => entry::write_draft(&host, &p),
            "addArticle" => articles::add_article(&host, &p),
            "copyAsDraft" => issue::copy_as_draft(&host, &p),
            "guardInvoice" => issue::guard_invoice(&host, &p),
            "markSent" => billing::mark_sent(&host, &p),
            "markReturned" => billing::mark_returned(&host, &p),
            "withdrawReminder" => billing::withdraw_reminder(&host, &p),
            "takeOver" => billing::take_over(&host, &p),
            "resume" => billing::resume(&host, &p),
            "itemOpened" => billing::item_opened(&host, &p),
            "itemSettled" => billing::item_settled(&host, &p),
            "agreeInstalments" => plan::agree(&host, &p),
            "endInstalments" => plan::end(&host, &p),
            "decide" => dunning::decide(&host, &p),
            "guardKept" => dunning::guard_kept(&host, &p),
            "guardPlan" => dunning::guard_plan(&host, &p),
            "dunningState" => dunning::dunning_state(&host, &p),
            "remind" => dunning::remind(&host, &p),
            "letters" => letters::letters(&host, &p),
            "dispatch" => dispatch::dispatch(&host, &p),
            "sendAgain" => dispatch::send_again(&host, &p),
            "settle" => dunning::settle(&host, &p),
            "setup" => setup::setup(&host, &p),
            "cancel" => cancel::cancel(&host, &p),
            "reverseFees" => cancel::reverse_fees(&host, &p),
            "issueWaiting" => run::issue_waiting(&host, &p),
            other => Err(error(
                "invoicing.unknown_operation",
                404,
                "no such operation",
                "See the operations in the module's README.",
                json!({ "op": other }),
            )),
        };
        out.map(|v| v.to_string())
    }
}

export!(Invoicing);
