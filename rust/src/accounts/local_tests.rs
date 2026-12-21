//! Local model servers: where an address is, how a URL is spelled, and the phrase
//! that says a server cannot do what an account does.

use serde_json::json;

use crate::accounts::local::Served;
use crate::accounts::local::{
    choose_model, describe_model, describe_network, network_of, not_primary, parse_stand_in,
    server_url,
};
use crate::model::tiers::Tier;

#[test]
fn an_address_is_located_by_its_ranges() {
    for (address, network) in [
        ("127.0.0.1", "machine"),
        ("::1", "machine"),
        ("::ffff:10.1.2.3", "lan"),
        ("10.0.0.1", "lan"),
        ("172.16.0.1", "lan"),
        ("172.32.0.1", "internet"),
        ("192.168.1.1", "lan"),
        ("169.254.9.9", "lan"),
        ("100.100.1.1", "vpn"),
        ("100.128.0.1", "internet"),
        ("8.8.8.8", "internet"),
        ("fd7a:115c:a1e0::1", "vpn"),
        ("fe80::1", "lan"),
        ("fc00::1", "lan"),
        ("2001:db8::1", "internet"),
    ] {
        assert_eq!(network_of(address), network, "{address}");
    }
}

#[test]
fn a_server_url_is_http_s_without_a_trailing_slash_or_a_path() {
    assert_eq!(
        server_url(" http://ml.lan:8003/ ").unwrap(),
        "http://ml.lan:8003"
    );
    assert_eq!(
        server_url("https://x.example///").unwrap(),
        "https://x.example"
    );
    for bad in ["ftp://h", "ml.lan:8003", "", "http://"] {
        let error = server_url(bad).unwrap_err();
        assert!(error.message.contains("needs --url"), "{bad}: {error:?}");
    }
}

#[test]
fn a_stand_in_is_a_tier_and_the_model_is_named_or_the_only_one() {
    assert_eq!(parse_stand_in(Some(" t2 ")).unwrap(), Some(Tier::T2));
    assert_eq!(parse_stand_in(None).unwrap(), None);
    assert!(parse_stand_in(Some("giant")).is_err());
    assert!(
        parse_stand_in(Some("opus")).is_err(),
        "a class word is not a tier"
    );
    let served = [
        Served {
            id: "a".into(),
            context_window: Some(4096),
        },
        Served {
            id: "b".into(),
            context_window: None,
        },
    ];
    assert!(choose_model(&served, Some("a")).is_ok());
    assert!(choose_model(&served, Some("c")).is_err());
    assert!(
        choose_model(&served, None).is_err(),
        "several served and none named: asked about"
    );
    assert!(choose_model(std::slice::from_ref(served.first().unwrap()), None).is_ok());
}

#[test]
fn the_phrases_read_as_node_wrote_them() {
    let model = json!({ "id": "qwen3.6-35b-a3b", "contextWindow": 131_072, "tools": true });
    assert_eq!(
        describe_model(&model, "T3"),
        "qwen3.6-35b-a3b as T3 (131072 tokens, tools)"
    );
    assert_eq!(describe_network("internet"), "over the internet");
    assert_eq!(describe_network("vpn"), "local (VPN)");
    let refused = not_primary("ml", "be signed in to; it has no login", Some(Tier::T4));
    assert_eq!(refused.code, crate::model::cli::exit::USAGE);
    assert_eq!(
        refused.message,
        "\"ml\" is a local model server, so it cannot be signed in to; it has no login."
    );
    assert_eq!(
        refused.hint.unwrap(),
        "It answers T4 (haiku) work and below for your sessions through the router (`zclaude router on`); the main agent stays on Claude."
    );
    let default = not_primary("ml", "be the account sessions start on", None)
        .hint
        .unwrap();
    assert!(
        default.starts_with("It answers T3 (sonnet) work and below"),
        "{default}"
    );
}
