//! An insertion-ordered list of name and value pairs. JavaScript objects keep
//! the order keys were first set in, and several files Node writes (the
//! `--settings` file, the launch table) take their line order from that.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pairs(Vec<(String, String)>);

impl Pairs {
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Set a value: an existing name keeps its place, a new one goes last.
    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.0.iter_mut().find(|(key, _)| key == name) {
            Some(slot) => slot.1 = value,
            None => self.0.push((name.to_owned(), value)),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.0.retain(|(key, _)| key != name);
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<'a> FromIterator<(&'a str, &'a str)> for Pairs {
    fn from_iter<T: IntoIterator<Item = (&'a str, &'a str)>>(iter: T) -> Self {
        let mut pairs = Self::default();
        for (name, value) in iter {
            pairs.set(name, value);
        }
        pairs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_name_keeps_its_first_place() {
        let mut pairs: Pairs = [("b", "1"), ("a", "2")].into_iter().collect();
        pairs.set("b", "3");
        let all: Vec<_> = pairs.iter().collect();
        assert_eq!(all, [("b", "3"), ("a", "2")]);
        pairs.remove("b");
        assert_eq!(pairs.get("b"), None);
    }
}
