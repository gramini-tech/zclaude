//! The clock as every writer takes it: a millisecond instant, so a test can
//! pin it and a daemon passes the real one.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub ms: i64,
}

impl Now {
    /// The process's clock.
    #[must_use]
    pub fn real() -> Self {
        Self {
            ms: crate::model::time::now_ms(),
        }
    }

    /// JavaScript's `new Date().toISOString()`.
    #[must_use]
    pub fn iso(&self) -> String {
        crate::model::time::iso(self.ms)
    }
}
