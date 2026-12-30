//! What a public registry has of a package: whether there is one of the name, its newest version,
//! and which faults are known of a version. All registries are asked at one place, <https://deps.dev>.

use std::fmt::Write as _;

use futures_util::future::join_all;
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::model::api::reason;

pub const FROM: &str = "https://api.deps.dev/v3/";
/// The registries that it knows.
const REGISTRIES: [&str; 7] = ["cargo", "npm", "pypi", "go", "maven", "nuget", "rubygems"];
/// Packages that one call asks for, and faults of each that are told by name.
const MOST: usize = 20;
const FAULTS: usize = 5;

/// A package as it is asked for: `npm:lodash@4.17.21`, the version left out for the newest.
#[derive(Debug, PartialEq, Eq)]
struct Wanted<'a> {
    registry: &'a str,
    name: &'a str,
    version: Option<&'a str>,
}

impl<'a> Wanted<'a> {
    fn of(text: &'a str) -> Result<Self, String> {
        let known = text.trim().split_once(':');
        let known = known.filter(|(registry, _)| REGISTRIES.contains(registry));
        let (registry, rest) = known.ok_or_else(|| {
            let all = REGISTRIES.join(", ");
            format!("{text}: write it as `npm:name` or `npm:name@version`; there are {all}.")
        })?;
        // The name of an npm package may itself begin with an @.
        let split = rest.rsplit_once('@').filter(|(name, _)| !name.is_empty());
        let (name, version) = split.map_or((rest, None), |(name, version)| (name, Some(version)));
        Ok(Self {
            registry,
            name,
            version,
        })
    }
}

#[derive(Debug, Deserialize)]
struct Package {
    versions: Vec<Version>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Version {
    #[serde(rename = "versionKey")]
    key: Key,
    published_at: String,
    /// The newest that is no trial.
    is_default: bool,
    is_deprecated: bool,
    deprecated_reason: String,
    licenses: Vec<String>,
    advisory_keys: Vec<Fault>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Key {
    version: String,
}

#[derive(Debug, Deserialize)]
struct Fault {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Advisory {
    title: String,
    #[serde(default)]
    cvss3_score: f64,
}

impl Version {
    fn day(&self) -> &str {
        self.published_at.get(..10).unwrap_or("no date")
    }
}

/// Where the registries are asked.
struct Asked<'a> {
    client: &'a Client,
    from: &'a Url,
}

/// The addresses that a call for these packages reaches.
pub fn addresses(wanted: &[String]) -> Vec<String> {
    let all = wanted.iter().filter_map(|text| Wanted::of(text).ok());
    all.map(|one| format!("{FROM}systems/{}/packages/{}", one.registry, one.name))
        .collect()
}

/// What the registries at `from` have of each, a line or a few for one.
pub async fn known(client: &Client, from: &str, wanted: &[String]) -> Result<String, String> {
    if wanted.is_empty() || wanted.len() > MOST {
        return Err(format!("Name between 1 and {MOST} packages."));
    }
    let from = Url::parse(from).map_err(|error| error.to_string())?;
    let asked = Asked {
        client,
        from: &from,
    };
    let all = join_all(wanted.iter().map(|text| asked.about(text))).await;
    let lines = all.into_iter().zip(wanted);
    let lines = lines.map(|(said, text)| said.unwrap_or_else(|why| format!("{text}: {why}")));
    Ok(lines.collect::<Vec<_>>().join("\n"))
}

impl Asked<'_> {
    /// What is at this place below; nothing where there is no such thing.
    async fn get<T: DeserializeOwned>(&self, path: &[&str]) -> Result<Option<T>, String> {
        let mut url = self.from.clone();
        if let Ok(mut parts) = url.path_segments_mut() {
            parts.pop_if_empty().extend(path);
        }
        let failed = |error: reqwest::Error| {
            let why = reason(&error);
            format!("the registry was not asked ({why}). This says nothing of the package.")
        };
        let answer = self.client.get(url).send().await.map_err(failed)?;
        if answer.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let answer = answer.error_for_status().map_err(failed)?;
        answer.json().await.map(Some).map_err(failed)
    }

    async fn about(&self, text: &str) -> Result<String, String> {
        let one = Wanted::of(text)?;
        let place = ["systems", one.registry, "packages", one.name];
        let package = self.get::<Package>(&place).await?;
        let versions = package.map(|package| package.versions).unwrap_or_default();
        match newest(&versions) {
            Some(newest) => self.version(&one, newest).await,
            None => Err("there is no public package of this name. Unless the project has a registry of its own for it, do not install it: whoever takes the name later may mean harm.".to_owned()),
        }
    }

    /// What there is to say of the version that is asked for.
    async fn version(&self, one: &Wanted<'_>, newest: &Version) -> Result<String, String> {
        let place = ["systems", one.registry, "packages", one.name];
        let named = one.version.unwrap_or(&newest.key.version);
        let place = [&place[..], &["versions", named]].concat();
        let Some(version) = self.get::<Version>(&place).await? else {
            return Err(format!(
                "there is no such version. The newest is {} of {}.",
                newest.key.version,
                newest.day()
            ));
        };
        let faults = version.advisory_keys.iter().take(FAULTS);
        let faults = join_all(faults.map(|fault| self.fault(&fault.id))).await;
        Ok(told(one, newest, &version, &faults))
    }

    async fn fault(&self, id: &str) -> String {
        match self.get::<Advisory>(&["advisories", id]).await {
            Ok(Some(about)) => format!("{id} ({}, {})", about.title, about.cvss3_score),
            _ => id.to_owned(),
        }
    }
}

/// The newest version that is no trial; the last that came out where all are.
fn newest(all: &[Version]) -> Option<&Version> {
    let default = all.iter().find(|version| version.is_default);
    default.or_else(|| all.iter().max_by_key(|version| &version.published_at))
}

fn told(one: &Wanted<'_>, newest: &Version, version: &Version, faults: &[String]) -> String {
    let named = &version.key.version;
    let licences = version.licenses.join(", ");
    let mut out = format!(
        "{}:{}@{named} of {}, licence {licences}",
        one.registry,
        one.name,
        version.day()
    );
    if *named == newest.key.version {
        out.push_str("; it is the newest");
    } else {
        let _ = write!(
            out,
            "; the newest is {} of {}",
            newest.key.version,
            newest.day()
        );
    }
    if version.is_deprecated {
        let _ = write!(
            out,
            "; given up by its makers: {}",
            version.deprecated_reason
        );
    }
    let count = version.advisory_keys.len();
    let _ = match count {
        0 => write!(out, "; no known faults"),
        _ => write!(out, "; {count} known faults: {}", faults.join(", ")),
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::{Answer, http_server};
    use serde_json::json;

    #[test]
    fn a_package_is_named_with_its_registry_and_perhaps_a_version() {
        let of = |text| Wanted::of(text).map(|one| (one.registry, one.name, one.version));
        assert_eq!(of("npm:@a/b"), Ok(("npm", "@a/b", None)));
        assert_eq!(of("npm:@a/b@1.0"), Ok(("npm", "@a/b", Some("1.0"))));
        assert_eq!(of("go:a.dev/x@v1"), Ok(("go", "a.dev/x", Some("v1"))));
        assert!(of("serde").is_err() && of("cpan:x").is_err());
        let reached = addresses(&["npm:@a/b".to_owned(), "serde".to_owned()]);
        assert_eq!(reached, [format!("{FROM}systems/npm/packages/@a/b")]);
    }

    fn version(number: &str, is_default: bool, faults: &[&str]) -> serde_json::Value {
        let faults: Vec<_> = faults.iter().map(|id| json!({ "id": id })).collect();
        json!({
            "versionKey": { "version": number }, "publishedAt": "2030-02-03T04:05:06Z",
            "isDefault": is_default, "licenses": ["MIT"], "advisoryKeys": faults,
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_registry_says_what_is_newest_what_is_wrong_and_what_is_not_there() {
        let (base, _) = http_server(|seen| match seen.path() {
            "/v3/systems/npm/packages/@a%2Fb" => Answer::ok(&json!({ "versions": [
                version("2.0", true, &[]), version("3.0-rc", false, &[]), version("1.0", false, &[]),
            ] })),
            "/v3/systems/npm/packages/@a%2Fb/versions/2.0" => {
                Answer::ok(&version("2.0", true, &[]))
            }
            "/v3/systems/npm/packages/@a%2Fb/versions/1.0" => {
                Answer::ok(&version("1.0", false, &["X-1", "X-2"]))
            }
            "/v3/advisories/X-1" => {
                Answer::ok(&json!({ "title": "Reads too far", "cvss3Score": 7.2 }))
            }
            "/v3/systems/npm/packages/down" => Answer::status(503, "no"),
            _ => Answer::status(404, "no"),
        });
        let wanted = [
            "npm:@a/b",
            "npm:@a/b@1.0",
            "npm:@a/b@9",
            "npm:nobody",
            "npm:down",
            "b",
        ];
        let wanted = wanted.map(str::to_owned);
        let said = known(
            &crate::model::testkit::web_client(),
            &format!("{base}/v3/"),
            &wanted,
        )
        .await
        .unwrap();
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(
            lines[0],
            "npm:@a/b@2.0 of 2030-02-03, licence MIT; it is the newest; no known faults"
        );
        assert_eq!(
            lines[1],
            "npm:@a/b@1.0 of 2030-02-03, licence MIT; the newest is 2.0 of 2030-02-03; 2 known faults: X-1 (Reads too far, 7.2), X-2"
        );
        assert!(
            lines[2].contains("no such version. The newest is 2.0"),
            "{said}"
        );
        assert!(lines[3].contains("no public package"), "{said}");
        assert!(lines[4].contains("says nothing of the package"), "{said}");
        assert!(lines[5].contains("write it as"), "{said}");
        assert!(
            known(&crate::model::testkit::web_client(), FROM, &[])
                .await
                .is_err()
        );
    }
}
