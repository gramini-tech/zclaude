//! What a Gemini call costs, for the spend window of a credits or metered account.
//!
//! Read from Google's pricing page (aistudio.google.com/docs/pricing, the paid tier's Standard
//! prices) on 21 Dec 2026. The owner reconciles the spend the ledger shows against AI Studio
//! billing (plan: "Spend is priced from the ledger and reconciled by the owner"). Thinking tokens
//! are billed as output, and the ledger's output count includes them (the translator adds
//! `thoughtsTokenCount` to it). Gemini 4's cached input is implicit caching only; from 12 Jan
//! 2027 its cache writes cost 1.25x input, which this table does not model (the translator sends
//! no cache control, so writes are Google's own). Gemini 3.8/3.6 Flash prices double on 1 Jan
//! 2027: the table carries today's, and its test names the date so the change is not missed.
//!
//! A model is priced by the longest family word its id contains, so a new release of a known
//! family needs no edit; an id of no known family is priced as the dearest row, so an unknown
//! model overstates spend and never hides it. Gemini 3.1 Pro above 200k prompt tokens costs more
//! than this table says (2x); the research role's prompts stay well below that.

/// Where Google publishes the prices.
pub const SOURCE_URL: &str = "https://aistudio.google.com/docs/pricing";

/// US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub family: &'static str,
    pub input: f64,
    pub cached_input: f64,
    pub output: f64,
}

const fn price(family: &'static str, input: f64, cached_input: f64, output: f64) -> Price {
    Price {
        family,
        input,
        cached_input,
        output,
    }
}

/// The first row is the dearest and the fallback; otherwise the longest matching family wins.
pub const PRICES: [Price; 8] = [
    price("gemini-4-carbon", 4.00, 0.20, 20.00),
    price("gemini-4-neon", 3.00, 0.15, 15.00),
    price("gemini-4-hydrogen", 1.50, 0.075, 7.50),
    price("gemini-helium", 1.50, 0.075, 7.50),
    price("gemini-3.1-pro", 2.00, 0.20, 12.00),
    price("flash-lite", 0.30, 0.03, 2.50),
    price("gemini-3.8-flash", 0.75, 0.075, 3.75),
    price("gemini-3.6-flash", 0.75, 0.075, 3.75),
];

/// The price of a model id.
#[must_use]
pub fn of(model: &str) -> Price {
    let id = model.to_ascii_lowercase();
    PRICES
        .iter()
        .filter(|p| id.contains(p.family))
        .max_by_key(|p| p.family.len())
        .copied()
        .unwrap_or(PRICES[0])
}

/// What one call cost, in US dollars. `input` excludes the cached tokens, as the ledger keeps it.
#[must_use]
#[allow(clippy::cast_precision_loss)] // token counts are far below 2^53
pub fn cost_usd(model: &str, input: u64, cached: u64, output: u64) -> f64 {
    let price = of(model);
    (input as f64 * price.input + cached as f64 * price.cached_input + output as f64 * price.output)
        / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_priced_by_its_family_and_an_unknown_one_as_the_dearest() {
        assert_eq!(of("gemini-4-neon").family, "gemini-4-neon");
        assert_eq!(of("gemini-4-hydrogen-preview").family, "gemini-4-hydrogen");
        assert_eq!(of("gemini-3.5-flash-lite").family, "flash-lite");
        assert_eq!(of("gemini-3.8-flash").family, "gemini-3.8-flash");
        assert_eq!(of("gemini-9-unheard-of").family, "gemini-4-carbon");
        // 1M input, 1M cached, 1M output on Neon: 3.00 + 0.15 + 15.00.
        let cost = cost_usd("gemini-4-neon", 1_000_000, 1_000_000, 1_000_000);
        assert!((cost - 18.15).abs() < 1e-9, "{cost}");
    }

    /// Google doubles Gemini 3.8 and 3.6 Flash on 1 Jan 2027 (pricing page, 21 Dec 2026): this
    /// fails from then on, so the table is updated rather than quietly understating spend.
    #[test]
    fn the_flash_rows_are_updated_by_the_first_of_january() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let january_first_2027 = 1_798_761_600;
        assert!(
            now < january_first_2027 || (of("gemini-3.8-flash").input - 1.50).abs() < 1e-9,
            "Gemini 3.8/3.6 Flash now cost 1.50 / 0.15 / 7.50: update PRICES"
        );
    }
}
