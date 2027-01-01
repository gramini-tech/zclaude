//! Numbers for tests that look random and are the same in every run.

#![allow(clippy::missing_panics_doc)]

pub struct Dice(pub u64);

impl Dice {
    pub fn below(&mut self, most: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33).cast_signed() % most
    }

    /// The place of one among `count`.
    pub fn one_of(&mut self, count: i64) -> usize {
        usize::try_from(self.below(count)).unwrap()
    }

    pub fn once_in(&mut self, times: i64) -> bool {
        self.below(times) == 0
    }
}
