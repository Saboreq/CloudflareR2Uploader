//! Fallback fonts for Chinese and Japanese.
//!
//! Slint asks Windows for one fallback font per script. For Han text that can be a Japanese font,
//! which lacks simplified characters, and nothing else is tried after it.

use slint::fontique_012::fontique::{Collection, FallbackKey, FamilyId, Script};

/// Installed Windows fonts to try first, per script.
const PREFERRED: [(&[u8; 4], &[&str]); 3] = [
    (b"Hani", &["Microsoft YaHei", "Microsoft JhengHei"]),
    (b"Hira", &["Yu Gothic", "Meiryo", "MS Gothic"]),
    (b"Kana", &["Yu Gothic", "Meiryo", "MS Gothic"]),
];

/// Sets the fallbacks for all text the app draws. Fonts that are not installed are skipped.
pub fn prefer_installed(collection: &mut Collection) {
    for (script, names) in PREFERRED {
        prefer(collection, Script::from_bytes(*script), names);
    }
}

/// A font for technical text. The software renderer cannot draw with a font that is not installed, so this
/// is the app's own font if there is no other.
pub fn mono() -> &'static str {
    let mut fonts = slint::fontique_012::shared_collection();
    if fonts.family_id("Consolas").is_some() {
        "Consolas"
    } else {
        "Inter"
    }
}

/// Puts the named fonts before the fallbacks `script` already has.
fn prefer(collection: &mut Collection, script: Script, names: &[&str]) {
    let key = FallbackKey::new(script, None);
    let mut families: Vec<FamilyId> = names
        .iter()
        .filter_map(|name| collection.family_id(name))
        .collect();
    if families.is_empty() {
        // An empty list would also hide the system's own choice.
        return;
    }
    // Once a list is set, the system is no longer asked, so its choice has to be part of the list.
    let existing: Vec<FamilyId> = collection.fallback_families(key).collect();
    families.extend(existing);
    collection.set_fallbacks(key, families.into_iter());
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use slint::fontique_012::fontique::{Blob, CollectionOptions, FontInfoOverride};

    use super::*;

    /// A collection with only the fonts "First" and "Second".
    fn two_fonts() -> (Collection, FamilyId, FamilyId) {
        let mut collection = Collection::new(CollectionOptions {
            shared: true,
            system_fonts: false,
        });
        let mut add = |bytes: &'static [u8], name: &str| {
            let info = FontInfoOverride {
                family_name: Some(name),
                ..Default::default()
            };
            collection.register_fonts(Blob::new(Arc::new(bytes)), Some(info))[0].0
        };
        let first = add(
            include_bytes!(
                "../../../src/CloudflareR2Uploader.Wpf/Resources/Fonts/Inter-Regular.ttf"
            ),
            "First",
        );
        let second = add(
            include_bytes!(
                "../../../src/CloudflareR2Uploader.Wpf/Resources/Fonts/Inter-Medium.ttf"
            ),
            "Second",
        );
        (collection, first, second)
    }

    const HAN: Script = Script::from_bytes(*b"Hani");

    #[test]
    fn preferred_fonts_come_before_the_existing_fallback() {
        let (mut collection, first, second) = two_fonts();
        collection.set_fallbacks(HAN, [first].into_iter());
        prefer(&mut collection, HAN, &["Not installed", "Second"]);
        assert!(collection.fallback_families(HAN).eq([second, first]));
    }

    #[test]
    fn missing_fonts_leave_the_existing_fallback_alone() {
        let (mut collection, first, _) = two_fonts();
        collection.set_fallbacks(HAN, [first].into_iter());
        prefer(&mut collection, HAN, &["Not installed"]);
        assert!(collection.fallback_families(HAN).eq([first]));
    }

    /// Reads the font files of this PC, so it proves nothing where the font is not installed.
    #[cfg(windows)]
    #[test]
    fn first_han_fallback_has_simplified_characters() {
        use slint::fontique_012::fontique::{QueryFamily, QueryStatus, SourceCache};

        let mut collection = Collection::new(CollectionOptions::default());
        prefer_installed(&mut collection);
        if collection.family_id("Microsoft YaHei").is_none() {
            return;
        }
        let first = collection.fallback_families(HAN).next().unwrap();

        let mut sources = SourceCache::default();
        let mut query = collection.query(&mut sources);
        query.set_families([QueryFamily::from(first)]);
        let mut missing = None;
        query.matches_with(|font| {
            let glyphs = font.charmap().unwrap();
            missing = Some("报告最终版".replace(|c| glyphs.map(c).is_some_and(|id| id != 0), ""));
            QueryStatus::Stop
        });
        assert_eq!(missing.as_deref(), Some(""));
    }
}
