//! The files that the program carries packed (`build.rs`).

/// A file of `rust/assets/` as it lies in the program.
#[derive(Debug, Clone, Copy)]
pub struct Carried(pub &'static [u8]);

/// The [`Carried`] file of this name under `rust/assets/`.
macro_rules! carried {
    ($name:expr) => {
        $crate::carried::Carried(include_bytes!(concat!(env!("OUT_DIR"), "/carried/", $name)))
    };
}
pub(crate) use carried;

impl Carried {
    /// Its bytes; none when the program itself is damaged.
    #[must_use]
    pub fn bytes(self) -> Vec<u8> {
        miniz_oxide::inflate::decompress_to_vec_zlib(self.0).unwrap_or_default()
    }

    #[must_use]
    pub fn text(self) -> String {
        String::from_utf8(self.bytes()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_carried_file_is_the_one_that_was_packed_and_a_damaged_one_is_empty() {
        let icon = include_bytes!("../assets/app/icon-192.png");
        assert_eq!(carried!("app/icon-192.png").bytes(), icon);
        let table = include_str!("../assets/providers.json");
        assert_eq!(carried!("providers.json").text(), table);
        assert!(carried!("providers.json").0.len() * 3 < table.len());
        assert_eq!(Carried(b"not packed").bytes(), [] as [u8; 0]);
    }
}
