//! What a machine that was taken out still knows. Its copy cannot be called back, so the logins are
//! renewed, which makes the ones it has useless; a key has to be replaced by the person.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::entries::{Entries, Entry, Key, Kind, Login};

/// A machine that was taken out.
#[derive(Serialize, Deserialize)]
struct Gone {
    label: String,
    /// The secrets that it had, each as it was then.
    #[serde(default)]
    knew: BTreeMap<String, [i64; 2]>,
}

/// Which one of the secrets that were ever at `key` stands there: no clock is asked.
fn mark(key: &Key, entry: &Entry) -> Option<[i64; 2]> {
    entry.value.as_ref()?;
    if !key.kind.is_a_login() {
        return Some([entry.at, 0]);
    }
    let login: Login = entry.read()?;
    Some([login.sign_in, login.renewed.cast_signed()])
}

/// Whether a server is let in by something that stands in its entry.
fn has_a_key(server: &Entry) -> bool {
    let value = server.value.as_ref().map(|value| &value.0);
    let has = |table: &str| value.is_some_and(|value| value.get(table).is_some());
    has("env") || has("headers")
}

impl Entries {
    /// The secrets, each with what tells it from the ones before and after it.
    fn secrets(&self) -> impl Iterator<Item = (&Key, [i64; 2])> {
        use Kind::{ApiKey, Cloud, Drive, Login, McpLogin, McpServer, Recovery, Var, YearToken};
        let secret = [
            ApiKey, Cloud, Drive, Login, McpLogin, Recovery, Var, YearToken,
        ];
        let all = self.0.iter().filter(move |(key, entry)| {
            secret.contains(&key.kind) || (key.kind == McpServer && has_a_key(entry))
        });
        all.filter_map(|(key, entry)| Some((key, mark(key, entry)?)))
    }

    /// What is written down of a machine called `label` that is taken out now.
    #[must_use]
    pub fn taken_out(&self, label: &str) -> Value {
        let knew = self.secrets().map(|(key, mark)| (key.to_string(), mark));
        json!(Gone {
            label: label.to_owned(),
            knew: knew.collect(),
        })
    }

    /// The secrets that a machine which is out still has as they are now, with its name.
    #[must_use]
    pub fn known_outside(&self) -> Vec<(Key, String)> {
        let gone: Vec<Gone> = self.all(Kind::Gone).map(|(_, gone)| gone).collect();
        let by = |key: &Key, mark| {
            let knows = |gone: &&Gone| gone.knew.get(&key.to_string()) == Some(&mark);
            gone.iter().find(knows).map(|gone| gone.label.clone())
        };
        let all = self.secrets();
        all.filter_map(|(key, mark)| Some((key.clone(), by(key, mark)?)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_known_outside_until_it_is_another_one() {
        let mut all = Entries::default();
        let login = |renewed: u64| json!({ "grant": {}, "until_ms": 9, "from_ms": 1, "sign_in": 5, "renewed": renewed });
        let (key, signed) = (Kind::ApiKey.of("paid"), Kind::Login.of("work"));
        all.put(key.clone(), Some(json!({ "apiKey": "k" })), "me", 10);
        all.put(signed.clone(), Some(login(1)), "me", 10);
        all.put(Kind::Pin.of("~/x"), Some(json!("work")), "me", 10);
        let gone = all.taken_out("old laptop");
        all.put(Kind::Gone.of("1"), Some(gone), "me", 20);
        let named = |key: &Key| (key.clone(), "old laptop".to_owned());
        assert_eq!(all.known_outside(), [named(&signed), named(&key)]);
        all.put(signed, Some(login(2)), "me", 1);
        assert_eq!(
            all.known_outside(),
            [named(&key)],
            "whatever the clock says"
        );
        all.put(key, None, "me", 30);
        assert_eq!(all.known_outside(), []);
    }
}
