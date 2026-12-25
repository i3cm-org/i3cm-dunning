//! What the module sets up in a tenant: a customer group and the configuration that names it.

use serde_json::{Value, json};

use crate::money::money;
use crate::state::Group;
use crate::{CONFIG, GROUP, Host, STAGE, config, find, module_room};

/// Lifecycle hook, as the module's account. Leaves alone what exists.
pub fn setup(host: &dyn Host, _params: &Value) -> Result<Value, String> {
    let templates = crate::letters::bring_templates(host)?;
    if config(host)?.is_some() {
        return Ok(json!({ "created": false, "templates": templates }));
    }
    let room = module_room(host)?;
    let mut ops = vec![];
    let group = match find(host, GROUP, None, 1)?.into_iter().next() {
        Some(id) => id,
        None => {
            let g = Group::default();
            ops.push(json!({ "op": "create", "ref": "inv_group", "room": room, "types": { GROUP: {
                "name": "Standard", "paymentDays": g.payment_days, "way": g.way, "decideAfterDays": g.decide_after,
                "instalmentGraceDays": g.grace } } }));
            for s in &g.stages {
                let name = format!("inv_stage_{}", s.level);
                ops.push(
                    json!({ "op": "create", "ref": name, "room": room, "types": { STAGE: {
                    "level": s.level, "afterDays": s.after, "fee": money(s.fee, "EUR") } } }),
                );
                ops.push(json!({ "op": "link", "reference": "invoicing:Stage.stageGroup", "from": name, "to": "inv_group" }));
            }
            "inv_group".to_string()
        }
    };
    ops.push(json!({ "op": "create", "ref": "inv_config", "room": room, "types": { CONFIG: {
        "dunningActive": false, "invoicePrefix": "R", "reminderPrefix": "M", "smallestAmount": money(100 * crate::money::CENT, "EUR") } } }));
    ops.push(json!({ "op": "link", "reference": "invoicing:Config.defaultGroup", "from": "inv_config", "to": group }));
    host.order(&Value::Array(ops))?;
    Ok(json!({ "created": true, "templates": templates }))
}
