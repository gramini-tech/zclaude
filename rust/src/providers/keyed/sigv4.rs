//! `AWS` Signature Version 4 for one request (Bedrock): the canonical request over the headers
//! cdeck sends, the string to sign, and the derived signing key, each as `AWS` publishes the
//! steps, so its published examples are the tests.

use std::fmt::Write as _;

use hkdf::hmac::{Hmac, KeyInit as _, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

pub const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// The `AWS` scope every request of a service is signed for.
const TERMINATOR: &str = "aws4_request";

/// A credential: what `aws configure export-credentials` prints, or two values an account declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keys {
    pub id: String,
    pub secret: String,
    pub session: Option<String>,
}

/// What a signature adds to a request. `headers` are the ones signed, in the order the
/// `Authorization` header names them, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub authorization: String,
    /// `x-amz-date`, `x-amz-content-sha256` and, with a session, `x-amz-security-token`.
    pub headers: Vec<(&'static str, String)>,
}

impl Keys {
    /// The credential `aws configure export-credentials` prints: `JSON` with `AccessKeyId` and
    /// `SecretAccessKey`, and `SessionToken` when a role or SSO was assumed. `None` for anything
    /// else, so a bearer key is never mistaken for it.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text.trim()).ok()?;
        let field = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|found| !found.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            id: field("AccessKeyId")?,
            secret: field("SecretAccessKey")?,
            session: field("SessionToken"),
        })
    }
}

/// The region of an `AWS` host: the label before `amazonaws.com` or `api.aws` (`bedrock-runtime.
/// us-east-1.amazonaws.com`, `bedrock-mantle.eu-west-2.api.aws`). `None` for any other host, and
/// for one whose region is still a placeholder.
#[must_use]
pub fn region_of(host: &str) -> Option<&str> {
    if host.contains('{') {
        return None;
    }
    // `service.<region>.amazonaws.com` or `service.<region>.api.aws`: four labels at the least.
    let labels: Vec<&str> = host.split('.').collect();
    let tail = labels.get(labels.len().checked_sub(2)?..)?;
    if !matches!(tail, ["amazonaws", "com"] | ["api", "aws"]) {
        return None;
    }
    let region = labels.get(labels.len().checked_sub(3)?)?;
    (!region.is_empty()).then_some(*region)
}

/// A request's canonical form: the method, the path (encoded once, `/` kept), the query sorted by
/// key, the headers (names lowercase and sorted, each `name:value` on its own line) and the
/// payload's hash, as `AWS` lays them out for every service but `S3`.
#[must_use]
pub fn canonical(
    method: &str,
    path: &str,
    query: &str,
    headers: &[(&str, &str)],
    payload: &[u8],
) -> String {
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => (encode(key), encode(value)),
            None => (encode(pair), String::new()),
        })
        .collect();
    pairs.sort();
    let mut sorted: Vec<(String, String)> = headers
        .iter()
        .map(|(name, value)| {
            let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
            (name.to_ascii_lowercase(), collapsed)
        })
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut lines = String::new();
    for (name, value) in &sorted {
        lines.extend([name, ":", value, "\n"]);
    }
    let names: Vec<&str> = sorted.iter().map(|(name, _)| name.as_str()).collect();
    let mut out = String::with_capacity(256 + lines.len());
    let _ = write!(
        out,
        "{method}\n{}\n{}\n{lines}\n{}\n{}",
        uri(path),
        pairs
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("&"),
        names.join(";"),
        crate::model::paths::hex(&Sha256::digest(payload))
    );
    out
}

/// The signature of a canonical request: the string to sign, the key derived through the date,
/// the region and the service, and the `HMAC` over it.
#[must_use]
pub fn signature(
    keys: &Keys,
    service: &str,
    region: &str,
    canonical_request: &str,
    date: &str,
) -> Option<String> {
    if keys.secret.is_empty() || date.len() < 8 {
        return None;
    }
    let (day, _) = date.split_at(8);
    let scope = format!("{day}/{region}/{service}/{TERMINATOR}");
    let string_to_sign = format!(
        "{ALGORITHM}\n{date}\n{scope}\n{}",
        crate::model::paths::hex(&Sha256::digest(canonical_request.as_bytes()))
    );
    let dated = hmac(format!("AWS4{}", keys.secret).as_bytes(), day)?;
    let regional = hmac(&dated, region)?;
    let service_key = hmac(&regional, service)?;
    let signing = hmac(&service_key, TERMINATOR)?;
    Some(crate::model::paths::hex(&hmac(&signing, &string_to_sign)?))
}

/// `date` (`20261224T101520Z`) and the headers a signed request carries besides `Authorization`.
#[must_use]
pub fn date_of(now_ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|at| at.format("%Y%m%dT%H%M%SZ").to_string())
}

/// One `POST` signed. `target` is the path and the query unencoded (a path of the table, with its
/// `{model}` filled); `host` is the `Host` header's value.
/// The headers signed are `content-type`, `host`, `x-amz-content-sha256` and `x-amz-date`, and
/// `x-amz-security-token` with a session: all lowercase, all one value each.
#[must_use]
pub fn sign(
    keys: &Keys,
    service: &str,
    region: &str,
    host: &str,
    target: &str,
    payload: &[u8],
    now_ms: i64,
) -> Option<Signed> {
    let date = date_of(now_ms)?;
    let payload_hash = crate::model::paths::hex(&Sha256::digest(payload));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers: Vec<(&'static str, String)> = vec![
        ("content-type", "application/json".to_owned()),
        ("host", host.to_owned()),
        ("x-amz-content-sha256", payload_hash.clone()),
        ("x-amz-date", date.clone()),
    ];
    if let Some(session) = keys.session.as_ref().filter(|s| !s.is_empty()) {
        headers.push(("x-amz-security-token", session.clone()));
    }
    headers.sort_by(|a, b| a.0.cmp(b.0));
    let flat: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let canonical_request = canonical("POST", path, query, &flat, payload);
    let signature = signature(keys, service, region, &canonical_request, &date)?;
    let names = headers
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(";");
    let (day, _) = date.split_at(8);
    Some(Signed {
        authorization: format!(
            "{ALGORITHM} Credential={}/{day}/{region}/{service}/{TERMINATOR}, SignedHeaders={names}, Signature={signature}",
            keys.id
        ),
        headers,
    })
}

fn hmac(key: &[u8], text: &str) -> Option<Vec<u8>> {
    let mut mac = HmacSha256::new_from_slice(key).ok()?;
    mac.update(text.as_bytes());
    Some(mac.finalize().into_bytes().to_vec())
}

/// `URI`-encode as `AWS` does for the canonical form: letters, digits and `-._~` stay, the rest is
/// a byte in upper-case hex.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn uri(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example key of `AWS`'s "Examples: Signature Version 4 signing process".
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
    /// The empty payload's hash, as every example prints it.
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const DATE: &str = "20150830T123600Z";

    fn keys() -> Keys {
        Keys {
            id: "AKIDEXAMPLE".to_owned(),
            secret: SECRET.to_owned(),
            session: None,
        }
    }

    /// The examples with host `example.amazonaws.com`, `20150830T123600Z`, service `service`,
    /// region `us-east-1`: `GET /` signs `5fa00fa3...`, `POST /` signs `5da7c1a2...`.
    #[test]
    fn the_published_examples_sign_as_aws_prints_them() {
        let headers = [("host", "example.amazonaws.com"), ("x-amz-date", DATE)];
        for (method, wanted) in [
            (
                "GET",
                "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31",
            ),
            (
                "POST",
                "5da7c1a2acd57cee7505fc6676e4e544621c30862966e37dddb68e92efbe5d6b",
            ),
        ] {
            let canonical_request = canonical(method, "/", "", &headers, &[]);
            assert_eq!(
                canonical_request,
                format!(
                    "{method}\n/\n\nhost:example.amazonaws.com\nx-amz-date:{DATE}\n\nhost;x-amz-date\n{EMPTY}"
                ),
                "the canonical request as AWS prints it"
            );
            assert_eq!(
                signature(&keys(), "service", "us-east-1", &canonical_request, DATE),
                Some(wanted.to_owned()),
                "{method}"
            );
        }
    }

    /// The IAM `ListUsers` example of the same page, with a query and a content type.
    #[test]
    fn a_query_and_a_content_type_are_signed() {
        let headers = [
            (
                "content-type",
                "application/x-www-form-urlencoded; charset=utf-8",
            ),
            ("host", "iam.amazonaws.com"),
            ("x-amz-date", DATE),
        ];
        let canonical_request = canonical(
            "GET",
            "/",
            "Action=ListUsers&Version=2010-05-08",
            &headers,
            &[],
        );
        assert_eq!(
            canonical_request,
            format!(
                "GET\n/\nAction=ListUsers&Version=2010-05-08\ncontent-type:application/x-www-form-urlencoded; charset=utf-8\nhost:iam.amazonaws.com\nx-amz-date:{DATE}\n\ncontent-type;host;x-amz-date\n{EMPTY}"
            )
        );
        assert_eq!(
            signature(&keys(), "iam", "us-east-1", &canonical_request, DATE),
            Some("5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7".to_owned())
        );
    }

    #[test]
    fn a_whole_request_is_signed_with_its_own_headers() {
        // 2015-08-30T12:36:00Z.
        let now_ms = 1_440_938_160_000;
        let signed = sign(
            &keys(),
            "bedrock",
            "us-east-1",
            "bedrock-runtime.us-east-1.amazonaws.com",
            "/model/x:one/invoke?b=2&a=1",
            br#"{"a":1}"#,
            now_ms,
        )
        .expect("a signature");
        assert_eq!(
            signed.headers,
            [
                ("content-type", "application/json".to_owned()),
                ("host", "bedrock-runtime.us-east-1.amazonaws.com".to_owned()),
                (
                    "x-amz-content-sha256",
                    crate::model::paths::hex(&Sha256::digest(br#"{"a":1}"#))
                ),
                ("x-amz-date", DATE.to_owned()),
            ]
        );
        assert!(signed.authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/bedrock/aws4_request, SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date, Signature="), "{}", signed.authorization);
        // The same request signed again gives the same signature; another payload, another one.
        let again = sign(
            &keys(),
            "bedrock",
            "us-east-1",
            "bedrock-runtime.us-east-1.amazonaws.com",
            "/model/x:one/invoke?b=2&a=1",
            br#"{"a":1}"#,
            now_ms,
        )
        .unwrap();
        assert_eq!(again, signed);
        let other = sign(
            &keys(),
            "bedrock",
            "us-east-1",
            "bedrock-runtime.us-east-1.amazonaws.com",
            "/model/x:one/invoke?b=2&a=1",
            b"{}",
            now_ms,
        )
        .unwrap();
        assert_ne!(other, signed);
        // A session token is signed and sent.
        let assumed = Keys {
            session: Some("tok".to_owned()),
            ..keys()
        };
        let signed = sign(&assumed, "bedrock", "us-east-1", "h", "/", &[], now_ms).unwrap();
        assert!(
            signed
                .headers
                .contains(&("x-amz-security-token", "tok".to_owned()))
        );
        assert!(signed.authorization.contains("x-amz-security-token"));
        // The query is sorted and the colon of a `:rawPredict` is encoded.
        let sorted = canonical("GET", "/models/m:rawPredict", "b=2&a=1", &[], &[]);
        assert!(
            sorted.starts_with("GET\n/models/m%3ArawPredict\na=1&b=2\n"),
            "{sorted}"
        );
    }

    #[test]
    fn a_credential_is_read_from_what_aws_prints_and_a_region_from_its_host() {
        let printed = "{\n  \"AccessKeyId\": \"AKIA...\",\n  \"SecretAccessKey\": \"s\",\n  \"SessionToken\": \"st\"\n}";
        let keys = Keys::parse(printed).unwrap();
        assert_eq!(
            (keys.id.as_str(), keys.session.as_deref()),
            ("AKIA...", Some("st"))
        );
        let plain = Keys::parse(
            r#"{"AccessKeyId":"id","SecretAccessKey":"sec","Expiration":"2026-12-25T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(plain.session, None);
        for not in [
            "",
            "bearer-token",
            r#"{"accessToken":"t"}"#,
            r#"{"AccessKeyId":"id"}"#,
        ] {
            assert!(Keys::parse(not).is_none(), "{not}");
        }
        assert!(
            sign(
                &Keys {
                    id: String::new(),
                    secret: String::new(),
                    session: None
                },
                "bedrock",
                "us-east-1",
                "h",
                "/",
                &[],
                0
            )
            .is_none(),
            "no secret, no signature"
        );
        assert_eq!(
            region_of("bedrock-runtime.us-east-1.amazonaws.com"),
            Some("us-east-1")
        );
        assert_eq!(
            region_of("bedrock-mantle.eu-west-2.api.aws"),
            Some("eu-west-2")
        );
        assert_eq!(region_of("bedrock-mantle.{region}.api.aws"), None);
        assert_eq!(region_of("api.githubcopilot.com"), None);
        assert_eq!(region_of("amazonaws.com"), None);
        assert_eq!(date_of(1_440_938_160_000).as_deref(), Some(DATE));
    }
}
