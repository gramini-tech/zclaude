//! Which account stands behind a name.

use std::collections::BTreeMap;

use serde_json::Value;

use super::entries::{Entries, Kind};

/// The account that `record` is, whatever it is called: what it says itself, or its server and
/// model, or whom its key (`email`) or its sign-in belongs to. `None`: nobody can tell yet.
#[must_use]
pub fn account_of(record: &Value, email: Option<&str>) -> Option<String> {
    let text = |at: &str| {
        let text = record.pointer(at).and_then(Value::as_str);
        text.filter(|text| !text.is_empty())
    };
    let both = |first: &str, second: &str| {
        let second = text(second).unwrap_or_default();
        Some(format!("{}|{second}", text(first)?))
    };
    let of_server = || both("/server/url", "/server/model/id");
    let of_key = || Some(format!("{}:{}", text("/provider")?, email?));
    let of_login = || {
        both(
            "/login/account/accountUuid",
            "/login/account/organizationUuid",
        )
    };
    let itself = text("/identity").map(ToOwned::to_owned);
    itself.or_else(of_server).or_else(of_key).or_else(of_login)
}

impl Entries {
    /// The account behind `name` ([`account_of`]).
    #[must_use]
    pub fn account(&self, name: &str) -> Option<String> {
        let record: Value = self.get(&Kind::Profile.of(name))?;
        let key: Option<Value> = self.get(&Kind::ApiKey.of(name));
        let email = key.as_ref().and_then(|key| key.get("email")?.as_str());
        account_of(&record, email.filter(|email| !email.is_empty()))
    }

    /// Every account by its name, with who it is.
    #[must_use]
    pub fn accounts(&self) -> BTreeMap<String, Option<String>> {
        let all = self.all::<Value>(Kind::Profile);
        all.map(|(name, _)| (name.to_owned(), self.account(name)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_account_is_told_by_itself_its_server_its_key_or_its_sign_in() {
        let server =
            json!({ "provider": "local", "server": { "url": "http://a", "model": { "id": "m" } } });
        let key = json!({ "provider": "zai" });
        let person =
            json!({ "login": { "account": { "accountUuid": "u", "organizationUuid": "o" } } });
        let named = json!({ "provider": "xai", "identity": "xai:me" });
        assert_eq!(account_of(&server, None).as_deref(), Some("http://a|m"));
        assert_eq!(account_of(&key, Some("me@x")).as_deref(), Some("zai:me@x"));
        assert_eq!(account_of(&key, None), None);
        assert_eq!(account_of(&named, Some("other")).as_deref(), Some("xai:me"));
        assert_eq!(account_of(&person, None).as_deref(), Some("u|o"));
        let nobody = json!({ "provider": "anthropic", "login": { "account": null } });
        assert_eq!(account_of(&nobody, None), None);
    }
}
