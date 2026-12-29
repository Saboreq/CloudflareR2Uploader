//! Writes the manifest exactly as .NET's `JsonSerializer` does, so that both tools give the same file.

use uploader_core::{manifest::Manifest, time};

const LINE: &str = if cfg!(windows) { "\r\n" } else { "\n" };

pub fn write(manifest: &Manifest) -> String {
    let fields = [
        ("schemaVersion", manifest.schema_version.to_string()),
        ("version", text(&manifest.version)),
        ("installerUrl", text(&manifest.installer_url)),
        ("sha256", text(&manifest.sha256)),
        ("sizeBytes", manifest.size_bytes.to_string()),
        ("publishedUtc", format!("\"{}\"", published(manifest))),
        ("notes", text(&manifest.notes)),
        ("signatureAlgorithm", text(&manifest.signature_algorithm)),
        ("signature", text(&manifest.signature)),
    ];
    let lines: Vec<String> = fields
        .iter()
        .map(|(name, value)| format!("  \"{name}\": {value}"))
        .collect();
    format!("{{{LINE}{}{LINE}}}", lines.join(&format!(",{LINE}")))
}

/// The time with its offset, and without zeros at the end of the fraction.
fn published(manifest: &Manifest) -> String {
    let text = time::format_utc(manifest.published_utc);
    let text = text.trim_end_matches('Z').trim_end_matches('0');
    format!("{}+00:00", text.trim_end_matches('.'))
}

/// .NET writes everything as `\uXXXX` that could mean something in HTML, and all letters outside of ASCII.
fn text(value: &str) -> String {
    let mut json = String::from("\"");
    for c in value.chars() {
        match c {
            '\\' => json.push_str("\\\\"),
            '\n' => json.push_str("\\n"),
            '\r' => json.push_str("\\r"),
            '\t' => json.push_str("\\t"),
            '\u{8}' => json.push_str("\\b"),
            '\u{c}' => json.push_str("\\f"),
            ' '..='~' if !"\"&'+<>`".contains(c) => json.push(c),
            _ => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    json.push_str(&format!("\\u{unit:04X}"));
                }
            }
        }
    }
    json.push('"');
    json
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Signed by the .NET tool. The notes contain every ASCII character that an argument can have.
    const DOTNET: &[u8] = include_bytes!("../tests/fixtures/dotnet-manifest.json");

    #[test]
    fn the_file_is_the_same_as_that_of_dotnet() {
        let manifest = Manifest::parse(DOTNET).unwrap();
        assert!(manifest.notes.contains("Zażółć — 安全 ✅ 🚀"));
        let expected = String::from_utf8(DOTNET.to_vec()).unwrap();
        // .NET uses the line ends of the system it runs on.
        assert_eq!(write(&manifest).replace("\r\n", "\n"), expected);
    }

    #[test]
    fn times_have_no_zeros_at_the_end() {
        let mut manifest = Manifest::parse(DOTNET).unwrap();
        for (input, output) in [
            (
                "2026-08-04T13:15:04.1234567Z",
                "2026-08-04T13:15:04.1234567+00:00",
            ),
            (
                "2026-08-04T13:15:04.1200000Z",
                "2026-08-04T13:15:04.12+00:00",
            ),
            ("2026-08-04T13:15:00.0000000Z", "2026-08-04T13:15:00+00:00"),
        ] {
            manifest.published_utc = time::parse_utc(input).unwrap();
            assert_eq!(published(&manifest), output);
        }
    }
}
