//! What the owner declares about an account that is reached with a key, because most providers
//! have no usage source: the profile's `limits` object.
//!
//! ```json
//! {"plan": "free", "requestsPerMinute": 10, "requestsPerDay": 250, "tokensPerMinute": 250000}
//! {"plan": "metered", "dailyBudgetUsd": 5}
//! {"plan": "credits", "monthlyUsd": 10, "rolloverMonths": 12}
//! {"plan": "subscription"}
//! ```
//!
//! The three rate limits are optional on every plan. A plan that is absent, unknown or missing
//! the number it needs reads as what its driver says of an unstated one, the safe reading: Free
//! for Google (which takes no repository content, see `google::rule`), a budget of nothing for a
//! key of any other provider. `check` is the strict reading `account add` applies, so a typo is
//! refused where it is typed.

use serde_json::Value;

use crate::providers::Billing;

/// How the account is paid for, as declared.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Plan {
    Free,
    /// Pay per token under a daily budget the owner must declare.
    Metered {
        daily_budget_usd: f64,
    },
    /// A monthly credit (a Google AI plan's Gemini API credit) that rolls over.
    Credits {
        monthly_usd: f64,
        rollover_months: u32,
    },
    /// The key of a flat plan (Kimi Code, `MiniMax`): it costs the same used or not.
    Subscription,
}

/// The declared limits of one account.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub plan: Plan,
    pub requests_per_minute: Option<f64>,
    pub requests_per_day: Option<f64>,
    pub tokens_per_minute: Option<f64>,
}

/// A positive finite number, or nothing.
fn positive(declared: &Value, key: &str) -> Option<f64> {
    declared
        .get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
}

impl Limits {
    /// The lenient reading, which never fails: what the driver acts on. `unstated` is the plan of
    /// an account that declares none that can be read.
    #[must_use]
    pub fn from_declared(declared: &Value, unstated: Plan) -> Self {
        let plan = match declared.get("plan").and_then(Value::as_str) {
            Some("metered") => positive(declared, "dailyBudgetUsd")
                .map(|daily_budget_usd| Plan::Metered { daily_budget_usd }),
            Some("credits") => positive(declared, "monthlyUsd").map(|monthly_usd| Plan::Credits {
                monthly_usd,
                rollover_months: declared
                    .get("rolloverMonths")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0),
            }),
            Some("subscription") => Some(Plan::Subscription),
            Some("free") => Some(Plan::Free),
            _ => None,
        }
        .unwrap_or(unstated);
        Self {
            plan,
            requests_per_minute: positive(declared, "requestsPerMinute"),
            requests_per_day: positive(declared, "requestsPerDay"),
            tokens_per_minute: positive(declared, "tokensPerMinute"),
        }
    }

    /// The strict reading: a declaration `account add` takes. An absent object is `unstated`.
    ///
    /// # Errors
    ///
    /// The plan is unknown, a plan lacks the number it needs, or a number is not a positive one.
    pub fn check(declared: &Value, unstated: Plan) -> Result<Self, String> {
        if declared.is_null() {
            return Ok(Self::from_declared(declared, unstated));
        }
        let Some(object) = declared.as_object() else {
            return Err("limits are an object, such as {\"plan\":\"free\"}".to_owned());
        };
        for key in object.keys() {
            if ![
                "plan",
                "dailyBudgetUsd",
                "monthlyUsd",
                "rolloverMonths",
                "requestsPerMinute",
                "requestsPerDay",
                "tokensPerMinute",
            ]
            .contains(&key.as_str())
            {
                return Err(format!("limits has no field \"{key}\""));
            }
        }
        for key in [
            "dailyBudgetUsd",
            "monthlyUsd",
            "requestsPerMinute",
            "requestsPerDay",
            "tokensPerMinute",
        ] {
            if declared.get(key).is_some() && positive(declared, key).is_none() {
                return Err(format!("limits.{key} must be a positive number"));
            }
        }
        if declared
            .get("rolloverMonths")
            .is_some_and(|n| n.as_u64().and_then(|n| u32::try_from(n).ok()).is_none())
        {
            return Err("limits.rolloverMonths must be a whole number of months".to_owned());
        }
        match declared.get("plan").and_then(Value::as_str) {
            Some("metered") if positive(declared, "dailyBudgetUsd").is_none() => {
                return Err(
                    "a metered profile must declare its daily budget: limits.dailyBudgetUsd"
                        .to_owned(),
                );
            }
            Some("credits") if positive(declared, "monthlyUsd").is_none() => {
                return Err(
                    "a credits profile must declare its monthly credit: limits.monthlyUsd"
                        .to_owned(),
                );
            }
            Some("free" | "metered" | "credits" | "subscription") | None => {}
            Some(other) => {
                return Err(format!(
                    "limits.plan \"{other}\" is not subscription, credits, metered or free"
                ));
            }
        }
        Ok(Self::from_declared(declared, unstated))
    }

    #[must_use]
    pub fn billing(&self) -> Billing {
        match self.plan {
            Plan::Free => Billing::Free,
            Plan::Metered { daily_budget_usd } => Billing::Metered { daily_budget_usd },
            Plan::Credits {
                monthly_usd,
                rollover_months,
            } => Billing::Credits {
                monthly_usd,
                rollover_months,
            },
            Plan::Subscription => Billing::Subscription { weight: 1.0 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_declared_shape_reads_as_its_billing() {
        let billing = |v: Value| Limits::from_declared(&v, Plan::Free).billing();
        assert_eq!(
            billing(json!({"plan": "credits", "monthlyUsd": 10, "rolloverMonths": 12})),
            Billing::Credits {
                monthly_usd: 10.0,
                rollover_months: 12
            }
        );
        assert_eq!(
            billing(json!({"plan": "metered", "dailyBudgetUsd": 5})),
            Billing::Metered {
                daily_budget_usd: 5.0
            }
        );
        assert_eq!(billing(json!({"plan": "free"})), Billing::Free);
        assert_eq!(billing(Value::Null), Billing::Free, "absent is Free");
        assert_eq!(
            billing(json!({"plan": "metered"})),
            Billing::Free,
            "a metered plan with no budget is not trusted with repository content"
        );
        assert_eq!(
            billing(json!({"plan": "credits", "monthlyUsd": -3})),
            Billing::Free
        );
        assert_eq!(billing(json!({"plan": "platinum"})), Billing::Free);
        assert_eq!(
            billing(json!({"plan": "subscription"})),
            Billing::Subscription { weight: 1.0 }
        );
        let nothing = Plan::Metered {
            daily_budget_usd: 0.0,
        };
        assert_eq!(
            Limits::from_declared(&json!({"plan": "metered"}), nothing).plan,
            nothing,
            "a key with no budget is never spent"
        );
    }

    #[test]
    fn account_add_refuses_what_the_driver_would_quietly_read_as_free() {
        assert!(Limits::check(&Value::Null, Plan::Free).is_ok());
        assert!(Limits::check(&json!({"plan": "free", "requestsPerDay": 250}), Plan::Free).is_ok());
        for bad in [
            json!({"plan": "metered"}),
            json!({"plan": "credits"}),
            json!({"plan": "gold"}),
            json!({"plan": "free", "requestsPerMinute": 0}),
            json!({"plan": "credits", "monthlyUsd": 10, "rolloverMonths": -1}),
            json!({"plan": "free", "dailyBudget": 5}),
            json!("free"),
        ] {
            assert!(Limits::check(&bad, Plan::Free).is_err(), "{bad}");
        }
    }
}
