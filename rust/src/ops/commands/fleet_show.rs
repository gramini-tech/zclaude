//! `cdeck fleet` alone: what this machine's fleet is, what is wrong with it, and who asks to join.

use serde_json::Value;

use super::fleet::rows;
use super::{connect, text};
use crate::model::cli::{self, Outcome, Parsed, exit};
use crate::model::env::Env;

fn label_of(machines: &[Value], id: &str) -> String {
    let one = machines.iter().find(|one| text(one, "id") == id);
    one.map_or_else(|| id.to_owned(), |one| text(one, "label").to_owned())
}

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let fleet = client.get("fleet")?;
    if parsed.flag("json") {
        cli::print_json(&fleet);
        return Ok(exit::OK);
    }
    let machines = rows(&client.get("machines")?, "machines");
    for line in told(&fleet, &machines) {
        cli::out(&line);
    }
    Ok(exit::OK)
}

/// The fleet in lines: what it is, what is wrong, and who asks.
fn told(fleet: &Value, machines: &[Value]) -> Vec<String> {
    let name = text(fleet, "name");
    let leader = label_of(machines, text(fleet, "leader"));
    let mut says = match machines.len() {
        _ if name.is_empty() => Vec::new(),
        0 | 1 => vec![format!("{name}: this machine alone")],
        n => vec![format!("{name}: {n} machines, {leader} leads")],
    };
    let fault = text(fleet, "fault");
    says.extend(
        Some(fault)
            .filter(|fault| !fault.is_empty())
            .map(ToOwned::to_owned),
    );
    let out_of = text(fleet, "taken_out_of");
    if !out_of.is_empty() {
        says.push(format!("Another machine took this one out of {out_of}."));
    }
    if fleet.get("waiting").and_then(Value::as_u64) > Some(0) {
        says.push("Changes made here wait for the machine that leads.".to_owned());
    }
    let hindered = rows(fleet, "hindered").into_iter();
    says.extend(hindered.filter_map(|why| Some(format!("Not yet here: {}.", why.as_str()?))));
    says.extend(of_drive(fleet));
    says.extend(outside(fleet));
    let asks = rows(fleet, "knocks");
    says.extend(asks.iter().map(|knock| {
        let (label, digits) = (text(knock, "label"), text(knock, "digits"));
        format!("{label} asks to join and shows {digits}: cdeck fleet accept {label}")
    }));
    says
}

/// How it stands with the copy in Google Drive.
fn of_drive(fleet: &Value) -> Vec<String> {
    let Some(drive) = fleet.get("drive").filter(|drive| drive.is_object()) else {
        return Vec::new();
    };
    let of = format!("the Google Drive of {}", text(drive, "email"));
    let fault = text(drive, "fault");
    if fault.is_empty() {
        vec![format!("Kept in {of}.")]
    } else {
        vec![format!("Not kept in {of}: {fault}.")]
    }
}

/// The keys that a machine which was taken out still has. A login among them is renewed by itself.
fn outside(fleet: &Value) -> Option<String> {
    let known = rows(fleet, "known_outside");
    let is_key = |what: &&str| !what.contains("login/");
    let keys: Vec<&str> = known
        .iter()
        .map(|one| text(one, "what"))
        .filter(is_key)
        .collect();
    let by = known.first().map(|one| text(one, "by").to_owned())?;
    (!keys.is_empty()).then(|| {
        format!(
            "{by} was taken out and still knows {}. Replace them.",
            keys.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_fleet_says_who_leads_who_asks_and_what_waits() {
        let machines = [
            json!({ "id": "a", "label": "studio" }),
            json!({ "id": "b", "label": "lab" }),
        ];
        let mut fleet = json!({ "name": "home", "leader": "b", "waiting": 0, "knocks": [] });
        assert_eq!(told(&fleet, &machines), ["home: 2 machines, lab leads"]);
        assert_eq!(told(&fleet, &machines[..1]), ["home: this machine alone"]);
        fleet["waiting"] = json!(2);
        fleet["knocks"] = json!([{ "id": "c", "label": "desk", "digits": "012 345" }]);
        let says = told(&fleet, &machines);
        assert!(
            says[1].contains("wait for the machine that leads"),
            "{says:?}"
        );
        assert!(
            says[2].starts_with("desk asks to join and shows 012 345"),
            "{says:?}"
        );
        let faulty = json!({ "fault": "no key", "taken_out_of": "work" });
        assert_eq!(
            told(&faulty, &[]),
            ["no key", "Another machine took this one out of work."]
        );
    }
}
