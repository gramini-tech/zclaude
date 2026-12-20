//! The clock as every writer takes it: a millisecond instant, so a test can
//! pin it and a daemon passes the real one.

use zclaude_core::usage::iso_from_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub ms: i64,
}

impl Now {
    /// The process's clock.
    #[must_use]
    pub fn real() -> Self {
        Self {
            ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|since| i64::try_from(since.as_millis()).ok())
                .unwrap_or(i64::MAX),
        }
    }

    /// JavaScript's `new Date().toISOString()`.
    #[must_use]
    pub fn iso(&self) -> String {
        // A millisecond count sits far inside an f64's 52-bit mantissa: the conversion is exact.
        #[allow(clippy::cast_precision_loss)]
        {
            iso_from_ms(self.ms as f64)
        }
    }
}
