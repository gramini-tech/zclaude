//! A reading that is dear to make, kept for a while.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The last reading, for whoever asks soon after. Those that ask together share one.
#[derive(Debug)]
pub struct Kept<T>(Mutex<Option<(Instant, T)>>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Kept<T> {
    #[must_use]
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T: Clone> Kept<T> {
    /// The last one where it is younger than `most`, else another by `read`.
    pub fn within(&self, most: Duration, read: impl FnOnce() -> T) -> T {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, is)) = &*last
            && at.elapsed() < most
        {
            return is.clone();
        }
        let is = read();
        *last = Some((Instant::now(), is.clone()));
        is
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_serves_until_it_is_too_old() {
        let kept = Kept::new();
        assert_eq!(kept.within(Duration::MAX, || 1), 1);
        assert_eq!(kept.within(Duration::MAX, || 2), 1);
        assert_eq!(kept.within(Duration::ZERO, || 3), 3);
    }
}
