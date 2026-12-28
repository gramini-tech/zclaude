//! That product goes first, with how that is done well.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::super::{Here, tell};
use crate::model::kinds::Kind;
use crate::native::tools::list::product;
use crate::session::event::Body;

const PRODUCT: &str = "product";

/// Once a window, where this session settles that.
pub(super) fn told(told: &BTreeMap<String, Value>, here: &Here<'_>) -> Vec<Body> {
    if told.contains_key(PRODUCT) || !product::is_due(here.cx) {
        return Vec::new();
    }
    let kind = Kind::Product;
    let text = match (here.guide.is_light(), here.has_writer) {
        (true, false) => product::RULE_LIGHT.to_owned(),
        (true, true) => product::RULE_DECIDES.to_owned(),
        (false, _) => format!("{}\n{kind}: {}", product::RULE, kind.told()),
    };
    let is_known = tell(&format!("kind.{kind}"), json!(true), String::new(), None);
    vec![is_known, tell(PRODUCT, json!(true), text, None)]
}
