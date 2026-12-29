//! Reads the start of an object and prepares it for display. Nothing here runs or loads anything the
//! object refers to.

use quick_xml::{Reader, Writer, events::Event};
use tokio_util::sync::CancellationToken;
use uploader_core::text;

use crate::{
    client::Connection,
    error::{Error, Result, chain, from_transport},
};

const TEXT_LIMIT: u64 = 1024 * 1024;
const IMAGE_LIMIT: u64 = 20 * 1024 * 1024;
const PDF_LIMIT: u64 = 25 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Json,
    Xml,
    Csv,
    Markdown,
    /// Shown as source code only.
    Html,
    Svg,
    Image,
    Pdf,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preview {
    Text {
        kind: Kind,
        text: String,
        /// Only the start of the object is shown.
        truncated: bool,
        note: Option<&'static str>,
    },
    /// The complete file, to be decoded by the caller.
    Image(Vec<u8>),
    Pdf(Vec<u8>),
    /// Why there is no preview.
    None(&'static str),
}

/// The stored content type counts first, then the extension.
pub fn kind(content_type: &str, key: &str) -> Kind {
    let mime = content_type.split(';').next().unwrap_or_default();
    let mime = mime.trim().to_ascii_lowercase();
    let extension = text::extension(key).to_ascii_lowercase();
    match (mime.as_str(), extension.as_str()) {
        ("application/pdf", _) | (_, ".pdf") => Kind::Pdf,
        ("application/json", _) | (_, ".json") => Kind::Json,
        (mime, _) if mime.ends_with("+json") => Kind::Json,
        ("image/svg+xml", _) | (_, ".svg") => Kind::Svg,
        ("application/xml" | "text/xml", _) | (_, ".xml") => Kind::Xml,
        (mime, _) if mime.ends_with("+xml") => Kind::Xml,
        ("text/csv", _) | (_, ".csv") => Kind::Csv,
        (_, ".md" | ".markdown") => Kind::Markdown,
        ("text/html", _) | (_, ".html" | ".htm") => Kind::Html,
        (_, ".jpg" | ".jpeg" | ".png" | ".gif" | ".bmp" | ".webp" | ".tif" | ".tiff") => {
            Kind::Image
        }
        (mime, _) if mime.starts_with("image/") => Kind::Image,
        (
            _,
            ".txt" | ".log" | ".ini" | ".cfg" | ".conf" | ".cs" | ".js" | ".ts" | ".css" | ".ps1"
            | ".yml" | ".yaml" | ".toml" | ".rs",
        ) => Kind::Text,
        (mime, _) if mime.starts_with("text/") => Kind::Text,
        _ => Kind::None,
    }
}

impl Connection {
    pub async fn preview(
        &self,
        key: &str,
        size: u64,
        content_type: &str,
        cancel: &CancellationToken,
    ) -> Result<Preview> {
        let kind = kind(content_type, key);
        let limit = match kind {
            Kind::None => {
                return Ok(Preview::None(
                    "There is no preview for this type of object.",
                ));
            }
            Kind::Image => IMAGE_LIMIT,
            Kind::Pdf => PDF_LIMIT,
            _ => TEXT_LIMIT,
        };
        let is_whole = matches!(kind, Kind::Image | Kind::Pdf);
        if is_whole && size > limit {
            return Ok(Preview::None(
                "This object is too large for a preview. Download it to open it.",
            ));
        }
        // An empty object has no range that could be asked for.
        let bytes = if size == 0 {
            Vec::new()
        } else {
            self.read_start(key, limit, cancel).await?
        };
        Ok(match kind {
            Kind::Image => Preview::Image(bytes),
            Kind::Pdf => Preview::Pdf(bytes),
            kind => format_text(kind, &bytes, size > bytes.len() as u64),
        })
    }

    async fn read_start(
        &self,
        key: &str,
        limit: u64,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        self.retry("Preview", cancel, async || {
            let request = self.client.get_object().bucket(self.bucket()).key(key);
            let range = format!("bytes=0-{}", limit - 1);
            let mut response = request.range(range).send().await?;
            let mut bytes = Vec::new();
            while let Some(chunk) = response.body.next().await {
                bytes.extend_from_slice(&chunk.map_err(|error| from_transport(chain(&error)))?);
                if bytes.len() as u64 > limit {
                    return Err(Error::invalid("R2 sent more than was asked for."));
                }
            }
            Ok(bytes)
        })
        .await
    }
}

fn format_text(kind: Kind, bytes: &[u8], truncated: bool) -> Preview {
    let Some(source) = decode(bytes) else {
        return Preview::None("The object contains binary data.");
    };
    // The start of a document is not a valid one, so it stays as it is.
    let formatted = match kind {
        _ if truncated => Some(source.clone()),
        Kind::Json => format_json(&source),
        Kind::Xml => format_xml(&source),
        _ => Some(source.clone()),
    };
    let note = match (&formatted, kind) {
        (Some(_), _) => None,
        (None, Kind::Json) => {
            Some("This JSON could not be formatted, so the original text is shown.")
        }
        (None, _) => Some("This XML could not be formatted safely, so the original text is shown."),
    };
    Preview::Text {
        kind,
        text: formatted.unwrap_or(source),
        truncated,
        note,
    }
}

/// Reads UTF-8 and UTF-16 text. Returns nothing for binary data.
fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| read(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    };
    let text = match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => {
            let sample = &bytes[..bytes.len().min(8192)];
            let is_odd = |byte: &&u8| matches!(**byte, 1..8 | 14..32);
            if sample.contains(&0) || sample.iter().filter(is_odd).count() > sample.len() / 20 {
                return None;
            }
            let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
            String::from_utf8_lossy(bytes).into_owned()
        }
    };
    Some(text.replace('\0', "\u{FFFD}"))
}

/// Deep nesting would turn a small file into gigabytes of indentation.
const MAX_FORMATTED: usize = 8 * 1024 * 1024;

/// Adds line breaks and spaces only, so that numbers and names stay exactly as they are.
fn format_json(source: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(source).ok()?;
    let mut result = String::with_capacity(source.len() * 2);
    let mut depth = 0;
    let mut in_text = false;
    let mut chars = source.chars().peekable();
    let new_line = |result: &mut String, depth: usize| {
        result.push('\n');
        result.extend(std::iter::repeat_n("  ", depth));
    };
    while let Some(c) = chars.next() {
        if result.len() > MAX_FORMATTED {
            return None;
        }
        if in_text {
            result.push(c);
            match c {
                '\\' => result.extend(chars.next()),
                '"' => in_text = false,
                _ => {}
            }
            continue;
        }
        match c {
            c if c.is_ascii_whitespace() => {}
            '"' => {
                in_text = true;
                result.push(c);
            }
            '{' | '[' => {
                result.push(c);
                while chars.next_if(char::is_ascii_whitespace).is_some() {}
                if let Some(close) = chars.next_if(|next| matches!(next, '}' | ']')) {
                    result.push(close);
                } else {
                    depth += 1;
                    new_line(&mut result, depth);
                }
            }
            '}' | ']' => {
                depth -= 1;
                new_line(&mut result, depth);
                result.push(c);
            }
            ',' => {
                result.push(c);
                new_line(&mut result, depth);
            }
            ':' => result.push_str(": "),
            c => result.push(c),
        }
    }
    Some(result)
}

/// Puts each element on its own line, except inside text. A document type is refused, because it can
/// define entities.
fn format_xml(source: &str) -> Option<String> {
    #[derive(PartialEq)]
    enum Last {
        Nothing,
        Text,
        Entity,
        Start,
        Other,
    }
    let mut reader = Reader::from_str(source);
    let mut writer = Writer::new(Vec::new());
    let mut depth = 0usize;
    let mut last = Last::Nothing;
    // Spaces between two tags are old indentation. Next to an entity they belong to the text.
    let mut spaces = None;
    loop {
        let event = reader.read_event().ok()?;
        if writer.get_ref().len() > MAX_FORMATTED {
            return None;
        }
        if let Event::Text(text) = &event
            && text.iter().all(u8::is_ascii_whitespace)
        {
            spaces = Some(event);
            continue;
        }
        let is_entity = matches!(event, Event::GeneralRef(_));
        if let Some(spaces) = spaces.take()
            && (last == Last::Entity || is_entity)
        {
            writer.write_event(spaces).ok()?;
        }
        if let Event::End(_) = event {
            depth = depth.checked_sub(1)?;
        }
        let next = match &event {
            Event::DocType(_) => return None,
            Event::Eof => break,
            Event::Text(_) | Event::CData(_) => Last::Text,
            Event::GeneralRef(_) => Last::Entity,
            Event::Start(_) => Last::Start,
            _ => Last::Other,
        };
        let breaks = match event {
            Event::Text(_) | Event::CData(_) | Event::GeneralRef(_) => false,
            Event::End(_) => last == Last::Other,
            _ => matches!(last, Last::Start | Last::Other),
        };
        if breaks {
            writer.get_mut().push(b'\n');
            writer
                .get_mut()
                .extend(std::iter::repeat_n(b' ', depth * 2));
        }
        if let Event::Start(_) = event {
            depth += 1;
        }
        writer.write_event(event).ok()?;
        last = next;
    }
    (depth == 0 && source.contains('<')).then(|| String::from_utf8(writer.into_inner()).ok())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_come_from_type_and_name() {
        for (mime, key, expected) in [
            ("application/pdf", "x", Kind::Pdf),
            ("", "a/B.PDF", Kind::Pdf),
            ("application/problem+json; charset=utf-8", "x", Kind::Json),
            ("image/svg+xml", "x", Kind::Svg),
            ("application/atom+xml", "x", Kind::Xml),
            ("text/plain", "readme.md", Kind::Markdown),
            ("text/html", "x", Kind::Html),
            ("image/png", "x", Kind::Image),
            ("application/octet-stream", "photo.jpeg", Kind::Image),
            ("text/plain", "x", Kind::Text),
            ("application/zip", "x.zip", Kind::None),
        ] {
            assert_eq!(kind(mime, key), expected, "{mime} {key}");
        }
    }

    fn text(kind: Kind, bytes: &[u8]) -> (String, bool) {
        match format_text(kind, bytes, false) {
            Preview::Text { text, note, .. } => (text, note.is_some()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn json_is_indented_without_changing_values() {
        let source = br#"{"big":12345678901234567890.10,"t":"a, \"b\": [","e":[],"o":{ },"l":[1,{"x":null}]}"#;
        let expected = "{\n  \"big\": 12345678901234567890.10,\n  \"t\": \"a, \\\"b\\\": [\",\n  \"e\": [],\n  \"o\": {},\n  \"l\": [\n    1,\n    {\n      \"x\": null\n    }\n  ]\n}";
        assert_eq!(text(Kind::Json, source), (expected.to_owned(), false));
        assert_eq!(text(Kind::Json, b"{bad"), ("{bad".to_owned(), true));
    }

    #[test]
    fn xml_is_indented_and_entities_are_refused() {
        let (formatted, noted) = text(Kind::Xml, b"<a>\n<b>1 &amp; 2 &lt; &gt;</b>\n\n <c/></a>");
        assert_eq!(formatted, "<a>\n  <b>1 &amp; 2 &lt; &gt;</b>\n  <c/>\n</a>");
        assert!(!noted);
        let attack = b"<!DOCTYPE x [<!ENTITY e SYSTEM \"file:///c:/windows/win.ini\">]><x>&e;</x>";
        assert_eq!(
            text(Kind::Xml, attack),
            (String::from_utf8_lossy(attack).into(), true)
        );
        for bad in ["<a>", "<a></b>", "plain"] {
            assert!(text(Kind::Xml, bad.as_bytes()).1, "{bad}");
        }
    }

    #[test]
    fn active_content_stays_source_text() {
        let html = b"<script>alert(1)</script>";
        assert_eq!(text(Kind::Html, html).0.as_bytes(), html);
        assert_eq!(text(Kind::Svg, html).0.as_bytes(), html);
    }

    #[test]
    fn encodings_are_recognised_and_binary_data_is_not_shown() {
        assert_eq!(
            decode("\u{FEFF}zażółć".as_bytes()).as_deref(),
            Some("zażółć")
        );
        assert_eq!(decode(b"\xFF\xFEa\0b\0").as_deref(), Some("ab"));
        assert_eq!(decode(b"\xFE\xFF\0a\0b").as_deref(), Some("ab"));
        assert_eq!(decode(b"ab\0c"), None);
        assert_eq!(decode(&[1; 100]), None);
        assert_eq!(decode(b"").as_deref(), Some(""));
    }

    #[test]
    fn deep_nesting_does_not_grow() {
        let deep = format!("{}1{}", "[".repeat(20_000), "]".repeat(20_000));
        assert_eq!(text(Kind::Json, deep.as_bytes()), (deep.clone(), true));
        let deep = format!("{}x{}", "<a>".repeat(20_000), "</a>".repeat(20_000));
        assert_eq!(text(Kind::Xml, deep.as_bytes()), (deep.clone(), true));
    }
}
