//! PDF pages as pictures, through the renderer that is part of Windows.
//!
//! It keeps tens of megabytes for as long as the process lives, so only the preview process uses it.

use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
    core::{HRESULT, Result},
};

use crate::{PdfError, PdfPage};

/// ERROR_WRONG_PASSWORD
const WRONG_PASSWORD: HRESULT = HRESULT(0x8007_052B_u32 as i32);

pub struct Document(PdfDocument);

impl Document {
    pub fn open(bytes: &[u8]) -> std::result::Result<Self, PdfError> {
        if bytes.is_empty() {
            return Err(PdfError::Unreadable);
        }
        load(bytes)
            .map(Self)
            .map_err(|error| match error.code() == WRONG_PASSWORD {
                true => PdfError::NeedsPassword,
                false => PdfError::Unreadable,
            })
    }

    pub fn pages(&self) -> u32 {
        self.0.PageCount().unwrap_or(0)
    }

    /// `page` counts from zero. Neither side of the picture is longer than `longest`.
    pub fn render(&self, page: u32, longest: u32) -> std::result::Result<PdfPage, PdfError> {
        render(&self.0, page, longest).map_err(|_| PdfError::Unreadable)
    }
}

fn load(bytes: &[u8]) -> Result<PdfDocument> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    // Otherwise the writer closes the stream when it is dropped.
    writer.DetachStream()?;
    stream.Seek(0)?;
    PdfDocument::LoadFromStreamAsync(&stream)?.join()
}

fn render(document: &PdfDocument, page: u32, longest: u32) -> Result<PdfPage> {
    let page = document.GetPage(page)?;
    let size = page.Size()?;
    let (width, height) = (size.Width.max(1.0), size.Height.max(1.0));
    let scale = longest as f32 / width.max(height);
    let options = PdfPageRenderOptions::new()?;
    // Both sides are set, because an extreme page could otherwise get a side that is far too long.
    options.SetDestinationWidth((width * scale).max(1.0) as u32)?;
    options.SetDestinationHeight((height * scale).max(1.0) as u32)?;

    let stream = InMemoryRandomAccessStream::new()?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)?
        .join()?;
    // The sides are limited, so this is far below 4 GB.
    let length = stream.Size()? as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(length)?.join()?;
    let mut png = vec![0; length as usize];
    reader.ReadBytes(&mut png)?;
    Ok(PdfPage {
        png,
        width: width as u32,
        height: height as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document with empty pages of 300 x 150 points.
    fn pdf(pages: usize) -> Vec<u8> {
        let kids: Vec<String> = (0..pages).map(|page| format!("{} 0 R", page + 3)).collect();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!(
                "<< /Type /Pages /Kids [{}] /Count {pages} >>",
                kids.join(" ")
            ),
        ];
        let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 150] >>".to_owned();
        objects.extend(std::iter::repeat_n(page, pages));
        let mut pdf = "%PDF-1.4\n".to_owned();
        let mut offsets = String::new();
        for (index, object) in objects.iter().enumerate() {
            offsets += &format!("{:010} 00000 n \n", pdf.len());
            pdf += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
        }
        let (start, size) = (pdf.len(), objects.len() + 1);
        pdf += &format!(
            "xref\n0 {size}\n0000000000 65535 f \n{offsets}trailer\n\
             << /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
        );
        pdf.into_bytes()
    }

    #[test]
    fn a_page_becomes_a_picture_that_fits() {
        let document = Document::open(&pdf(2)).unwrap();
        assert_eq!(document.pages(), 2);
        let page = document.render(1, 600).unwrap();
        // 300 points are 400 pixels.
        assert_eq!((page.width, page.height), (400, 200));
        // The size is at a fixed place in a PNG file.
        assert_eq!(page.png[16..24], [0, 0, 2, 88, 0, 0, 1, 44]);
        assert!(document.render(2, 600).is_err());
    }

    #[test]
    fn damaged_files_are_errors() {
        for bytes in [&b"not a pdf"[..], b""] {
            assert!(matches!(Document::open(bytes), Err(PdfError::Unreadable)));
        }
    }
}
