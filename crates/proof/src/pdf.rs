//! PDF pages as images, through the renderer that is part of Windows.

use std::{fmt, path::Path};

use image::ImageFormat;
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
};

pub struct RenderedPage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub page_count: u32,
}

#[derive(Debug)]
pub enum PdfError {
    Unreadable(String),
    NoSuchPage { page: u32, page_count: u32 },
}

impl PdfError {
    fn unreadable(error: impl fmt::Display) -> Self {
        Self::Unreadable(error.to_string())
    }
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(reason) => write!(f, "This PDF cannot be read: {reason}"),
            Self::NoSuchPage { page, page_count } => write!(
                f,
                "Page {} does not exist; the PDF has {page_count}",
                u64::from(*page) + 1
            ),
        }
    }
}

/// Blocking. Call from a worker thread only. `page` is zero-based.
pub fn render_page(path: &Path, page: u32, target_width: u32) -> Result<RenderedPage, PdfError> {
    // Reading the file first means it is not locked while it is shown.
    let bytes = std::fs::read(path).map_err(PdfError::unreadable)?;
    if bytes.is_empty() {
        return Err(PdfError::unreadable("the file is empty"));
    }
    if u32::try_from(bytes.len()).is_err() {
        // The Windows stream functions take 32-bit lengths.
        return Err(PdfError::unreadable("the file is larger than 4 GB"));
    }

    let document = open_document(&bytes).map_err(PdfError::unreadable)?;
    let page_count = document.PageCount().map_err(PdfError::unreadable)?;
    if page >= page_count {
        return Err(PdfError::NoSuchPage { page, page_count });
    }

    let png = render_png(&document, page, target_width).map_err(PdfError::unreadable)?;
    let image = image::load_from_memory_with_format(&png, ImageFormat::Png)
        .map_err(PdfError::unreadable)?
        .into_rgba8();
    Ok(RenderedPage {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
        page_count,
    })
}

fn open_document(bytes: &[u8]) -> windows::core::Result<PdfDocument> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    // Otherwise the writer closes the stream when it is dropped.
    writer.DetachStream()?;
    stream.Seek(0)?;
    PdfDocument::LoadFromStreamAsync(&stream)?.join()
}

fn render_png(document: &PdfDocument, page: u32, width: u32) -> windows::core::Result<Vec<u8>> {
    let options = PdfPageRenderOptions::new()?;
    // The height follows from the shape of the page. The output format is PNG by default.
    options.SetDestinationWidth(width)?;

    let stream = InMemoryRandomAccessStream::new()?;
    document
        .GetPage(page)?
        .RenderWithOptionsToStreamAsync(&stream, &options)?
        .join()?;

    // A rendered page is far below 4 GB, so its size fits.
    let size = stream.Size()? as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size)?.join()?;
    let mut png = vec![0; size as usize];
    reader.ReadBytes(&mut png)?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
    };

    use super::*;

    /// A file in the temporary folder that is deleted at the end of the test.
    struct TempFile(PathBuf);

    impl TempFile {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn temp_pdf(bytes: &[u8]) -> TempFile {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "r2-proof-{}-{}.pdf",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let file = TempFile(std::env::temp_dir().join(name));
        std::fs::write(file.path(), bytes).unwrap();
        file
    }

    /// A valid PDF with blank A4 pages.
    fn minimal_pdf(pages: usize) -> Vec<u8> {
        // Object 1 is the catalogue, object 2 the page tree, and the pages start at object 3.
        let kids: String = (0..pages).map(|i| format!("{} 0 R ", i + 3)).collect();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"),
        ];
        objects.extend((0..pages).map(|_| {
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << >> >>".to_owned()
        }));

        let mut pdf = "%PDF-1.4\n".to_owned();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
        }
        let xref = pdf.len();
        let size = objects.len() + 1;
        // Every cross-reference entry must be exactly 20 bytes long.
        pdf += &format!("xref\n0 {size}\n0000000000 65535 f \n");
        for offset in offsets {
            pdf += &format!("{offset:010} 00000 n \n");
        }
        pdf += &format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n");
        pdf.into_bytes()
    }

    #[test]
    fn renders_requested_page_at_target_width() {
        let file = temp_pdf(&minimal_pdf(2));
        let page = render_page(file.path(), 1, 360).unwrap();
        assert_eq!((page.width, page.page_count), (360, 2));
        assert_eq!(page.rgba.len(), (page.width * page.height * 4) as usize);
    }

    #[test]
    fn page_past_the_end_is_an_error() {
        let file = temp_pdf(&minimal_pdf(2));
        assert!(matches!(
            render_page(file.path(), 2, 360),
            Err(PdfError::NoSuchPage {
                page: 2,
                page_count: 2
            })
        ));
    }

    #[test]
    fn damaged_and_empty_files_are_errors() {
        for bytes in [&b"not a pdf"[..], &b""[..]] {
            let file = temp_pdf(bytes);
            assert!(matches!(
                render_page(file.path(), 0, 360),
                Err(PdfError::Unreadable(_))
            ));
        }
    }
}
