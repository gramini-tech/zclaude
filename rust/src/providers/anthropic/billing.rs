//! What an Anthropic plan is worth in ranking: its size against a Pro plan.

use serde_json::Value;

use crate::providers::Billing;

/// A plan's weight from its rate-limit tier, else a floor from its subscription (Node's
/// `weightOf`).
fn weight_of(tier: Option<&str>, subscription: Option<&str>) -> f64 {
    match tier {
        Some("default_claude_pro") => 1.0,
        Some("default_claude_max_5x") => 5.0,
        Some("default_claude_max_20x") => 20.0,
        Some("default_team") => 1.25,
        Some("default_team_premium") => 6.25,
        _ => match subscription {
            Some("max") => 5.0,
            Some("team" | "enterprise") => 1.25,
            _ => 1.0,
        },
    }
}

/// An account's billing from what its login declares: `rateLimitTier` and `subscriptionType`.
pub fn billing(declared: &Value) -> Billing {
    let text = |field: &str| declared.get(field).and_then(Value::as_str);
    Billing::Subscription {
        weight: weight_of(text("rateLimitTier"), text("subscriptionType")),
    }
}

/// The plan a weight stands for, for the pages.
#[must_use]
pub fn plan_name(weight: f64) -> &'static str {
    match weight {
        w if (w - 20.0).abs() < f64::EPSILON => "Max 20x",
        w if (w - 5.0).abs() < f64::EPSILON => "Max 5x",
        w if (w - 6.25).abs() < f64::EPSILON => "Team Premium",
        w if (w - 1.25).abs() < f64::EPSILON => "Team",
        _ => "Pro",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_plan_is_its_tier_and_a_subscription_is_only_a_floor() {
        let weight = |declared: Value| match billing(&declared) {
            Billing::Subscription { weight } => weight,
            other => panic!("{other:?}"),
        };
        assert!((weight(json!({"rateLimitTier": "default_claude_max_20x"})) - 20.0).abs() < 1e-9);
        assert!((weight(json!({"subscriptionType": "max"})) - 5.0).abs() < 1e-9);
        assert!(
            (weight(json!({"rateLimitTier": "default_team", "subscriptionType": "max"})) - 1.25)
                .abs()
                < 1e-9
        );
        assert!((weight(json!({})) - 1.0).abs() < 1e-9);
        assert_eq!(plan_name(20.0), "Max 20x");
        assert_eq!(plan_name(1.0), "Pro");
    }
}
