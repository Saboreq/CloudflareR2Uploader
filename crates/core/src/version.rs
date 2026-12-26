//! Semantic versions, as used for updates.

use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub struct SemanticVersion {
    /// Kept as text, because the numbers may be larger than any integer type.
    core: [String; 3],
    prerelease: Vec<String>,
}

impl SemanticVersion {
    pub fn parse(text: &str) -> Option<Self> {
        let (rest, build) = match text.split_once('+') {
            Some((rest, build)) => (rest, Some(build)),
            None => (text, None),
        };
        if build.is_some_and(|build| !build.split('.').all(is_identifier)) {
            return None;
        }
        let (core, prerelease) = match rest.split_once('-') {
            Some((core, prerelease)) => (core, prerelease.split('.').collect()),
            None => (rest, Vec::new()),
        };
        if !prerelease
            .iter()
            .all(|id| is_identifier(id) && (!is_number(id) || !has_leading_zero(id)))
        {
            return None;
        }
        let mut parts = core.split('.');
        let mut part = || {
            let part = parts.next()?;
            (is_number(part) && !has_leading_zero(part)).then(|| part.to_owned())
        };
        let core = [part()?, part()?, part()?];
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            core,
            prerelease: prerelease.into_iter().map(str::to_owned).collect(),
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }

    /// The numbers for Windows file properties, which hold at most 65535 each.
    pub fn file_version(&self) -> Option<[u16; 3]> {
        let [major, minor, patch] = &self.core;
        Some([
            major.parse().ok()?,
            minor.parse().ok()?,
            patch.parse().ok()?,
        ])
    }
}

fn is_identifier(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn has_leading_zero(text: &str) -> bool {
    text.len() > 1 && text.starts_with('0')
}

fn compare_numbers(left: &str, right: &str) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

impl Ord for SemanticVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        for (left, right) in self.core.iter().zip(&other.core) {
            let order = compare_numbers(left, right);
            if order.is_ne() {
                return order;
            }
        }
        // A release is newer than its previews.
        match (self.is_prerelease(), other.is_prerelease()) {
            (false, true) => return Ordering::Greater,
            (true, false) => return Ordering::Less,
            _ => {}
        }
        for (left, right) in self.prerelease.iter().zip(&other.prerelease) {
            let order = match (is_number(left), is_number(right)) {
                (true, true) => compare_numbers(left, right),
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => left.cmp(right),
            };
            if order.is_ne() {
                return order;
            }
        }
        self.prerelease.len().cmp(&other.prerelease.len())
    }
}

impl PartialOrd for SemanticVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for SemanticVersion {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for SemanticVersion {}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> SemanticVersion {
        SemanticVersion::parse(text).unwrap_or_else(|| panic!("{text} must be valid"))
    }

    #[test]
    fn malformed_versions_are_rejected() {
        for text in [
            "",
            "1.0",
            "1.0.0.0",
            "01.0.0",
            "1.0.0-01",
            "1.0.0-alpha..1",
            "1.0.0-",
            "1.0.0+",
            "1.0.0+build..1",
            "1.0.0-alpha_1",
            "1.0.0+build_1",
            " 1.0.0",
            "1.0.0 ",
            "1.0.0\n",
            "1.0.0\r\n",
            "v1.0.0",
        ] {
            assert!(SemanticVersion::parse(text).is_none(), "{text:?}");
        }
    }

    #[test]
    fn order_follows_the_specification() {
        let ordered = [
            "1.0.0-999999999999999999999999999999999999",
            "1.0.0-1000000000000000000000000000000000000",
            "1.0.0-2000000000000000000000000000000000000",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-rc.2",
            "1.0.0-rc.10",
            "1.0.0",
            "1.0.10",
            "1.1.0",
            "999999999999999999999999.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(version(pair[0]) < version(pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn build_metadata_does_not_affect_the_order() {
        assert_eq!(
            version("1.2.3-rc.1+build.7"),
            version("1.2.3-rc.1+other.0999")
        );
    }

    #[test]
    fn file_versions_need_small_numbers() {
        assert_eq!(
            version("65535.65535.65535-rc.1").file_version(),
            Some([65535; 3])
        );
        assert_eq!(version("65536.0.0").file_version(), None);
    }
}
