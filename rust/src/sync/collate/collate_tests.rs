use super::*;
use crate::model::collate::locale_compare;
use crate::sync::testkit::golden_json;
use std::cmp::Ordering;

#[test]
fn orders_every_printable_ascii_character_as_node_does() {
    let v = golden_json("vectors.json");
    let want: Vec<String> = v["collation"]["chars"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    let mut got: Vec<String> = (32_u8..127).map(|b| char::from(b).to_string()).collect();
    got.sort_by(|a, b| locale_compare(a, b));
    assert_eq!(got, want);
}

#[test]
fn orders_words_as_node_does_including_four_hundred_random_ones() {
    let v = golden_json("vectors.json");
    let unsorted: Vec<String> = v["collation"]["unsorted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    let want: Vec<String> = v["collation"]["words"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    let mut got = unsorted;
    got.sort_by(|a, b| locale_compare(a, b));
    assert_eq!(got, want);
}

#[test]
fn icu_order_differs_from_byte_order_where_it_matters() {
    // Byte order puts every capital before every lower-case letter and `_` after the capitals.
    assert!("Zed" < "alpha" && "B" < "a" && "A" < "_x");
    assert_eq!(locale_compare("alpha", "Zed"), Ordering::Less);
    assert_eq!(locale_compare("a", "B"), Ordering::Less);
    assert_eq!(locale_compare("_x", "A"), Ordering::Less);
    assert_eq!(locale_compare("maxAttempts", "maxWaitMs"), Ordering::Less);
    assert_eq!(locale_compare("a", "A"), Ordering::Less);
    assert_eq!(locale_compare("ab", "Aa"), Ordering::Greater);
    assert_eq!(locale_compare("_readme", "a"), Ordering::Less);
    assert_eq!(locale_compare("a_b", "ab"), Ordering::Less);
}

#[test]
fn hashes_the_values_node_hashed() {
    for case in golden_json("vectors.json")["hashes"].as_array().unwrap() {
        assert_eq!(
            hash_of(&case["value"]),
            case["hash"].as_str().unwrap(),
            "{}",
            case["value"]
        );
    }
}

#[test]
fn equal_values_hash_equal_whatever_order_they_were_built_in() {
    let a = serde_json::json!({ "b": 1, "a": { "y": 1, "x": 2 } });
    let b = serde_json::json!({ "a": { "x": 2, "y": 1 }, "b": 1 });
    assert_eq!(hash_of(&a), hash_of(&b));
    assert_ne!(hash_of(&a), hash_of(&serde_json::json!({ "b": 1, "a": 1 })));
    assert_eq!(hash_of(&Value::Null), hash_of(&serde_json::json!(null)));
}
