//! `cdeck fleet` alone: what this machine's fleet is, what is wrong with it, and who asks to join.

use serde_json::Value;

use super::fleet::rows;
use super::fleet_kept::{kept, of_files};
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
    says.extend(fleet.get("files").into_iter().flat_map(of_files));
    says.extend(kept(fleet));
    let asks = rows(fleet, "knocks");
    says.extend(asks.iter().map(|knock| {
        let (label, digits) = (text(knock, "label"), text(knock, "digits"));
        format!("{label} asks to join and shows {digits}: cdeck fleet accept {label}")
    }));
    says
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
        fleet["files"] = json!({ "wants": 3, "bytes": 5_000_000, "hindered": ["a.md: no room"],
            "beside": [{ "name": "CLAUDE.md", "of": "lab", "file": "CLAUDE.conflict-lab-1.md" }] });
        assert_eq!(
            told(&fleet, &machines)[2..5],
            [
                "On their way here: 3 shared files, 5 MB.",
                "Not the same here: a.md: no room.",
                "CLAUDE.md was changed on two machines. What lab had is in ~/.claude/CLAUDE.conflict-lab-1.md."
            ]
        );
        let holds = json!({ "name": "home", "keys": ["GH_TOKEN", "MAPS_KEY"], "servers": [{ "name": "db" }] });
        assert_eq!(
            told(&holds, &[])[1..],
            ["Keys for commands: GH_TOKEN, MAPS_KEY.", "MCP servers: db."]
        );
        let talks = json!({ "name": "home", "inbox_bytes": 7 << 20 });
        assert_eq!(
            told(&talks, &[])[1..],
            ["The inbox takes 7 MB on this machine."]
        );
        let faulty = json!({ "fault": "no key", "taken_out_of": "work" });
        assert_eq!(
            told(&faulty, &[]),
            ["no key", "Another machine took this one out of work."]
        );
    }
}
