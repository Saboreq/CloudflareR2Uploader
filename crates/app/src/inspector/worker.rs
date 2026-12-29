//! Decodes pictures and renders PDF pages in a process of their own.
//!
//! Decoders and the PDF renderer of Windows keep a lot of memory after they are done, and a damaged file
//! may crash them. So this program starts itself again with a hidden argument. The file goes in over
//! stdin and pixels come back over stdout; nothing is written to disk or to the command line.
//!
//! In:  kind (1 byte), length, the file; then a page number for every page that is wanted.
//! Out: for every page either a status other than 0, or 0, a header and the pixels.
//! All numbers are little-endian and have 32 bits.

use std::{
    io::{self, Cursor, Read, Write},
    process::Stdio,
    sync::mpsc,
    time::Duration,
};

use image::{
    ColorType, DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader, Limits,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, ChildStdout, Command},
};
use uploader_platform::{PdfError, pdf};

const ARGUMENT: &str = "--preview-worker";
const TIMEOUT: Duration = Duration::from_secs(20);
/// The longest side of a picture that is sent back.
const LONGEST: u32 = 1600;
/// Larger files are not previewed, so this only stops nonsense.
const MAX_INPUT: u32 = 64 << 20;
const MAX_MEMORY: u64 = 512 << 20;
const MAX_PROCESS_MEMORY: usize = 1 << 30;
const MAX_FACTS: usize = 64 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image = 1,
    Pdf = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Problem {
    Unreadable = 1,
    TooLarge = 2,
    NeedsPassword = 3,
}

impl From<io::Error> for Problem {
    fn from(_: io::Error) -> Self {
        Self::Unreadable
    }
}

/// A decoded picture or one page of a PDF.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// The size before it was made smaller.
    pub full_width: u32,
    pub full_height: u32,
    pub pages: u32,
    pub rgba: Vec<u8>,
    /// What the file says about itself, such as the camera.
    pub facts: Vec<(String, String)>,
}

// The preview process

/// Runs the preview process if this is one. Returns false in the normal app.
pub fn run_if_asked() -> bool {
    if std::env::args_os()
        .nth(1)
        .is_none_or(|name| name != ARGUMENT)
    {
        return false;
    }
    // Without a parent there is nobody to report an error to.
    let _ = serve();
    true
}

fn serve() -> io::Result<()> {
    // Files from a bucket may be made to use up all memory. Decoders have limits of their own, but Windows
    // draws PDF files without one.
    uploader_platform::limit_memory(MAX_PROCESS_MEMORY)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let (kind, bytes) = read_file(&mut io::stdin().lock())?;
    let (pages, wanted) = mpsc::channel();
    // Stdin closes when the app closes the preview or ends in any way. Then this process ends too, even
    // in the middle of a difficult file.
    std::thread::spawn(move || {
        while let Ok(page) = read_number(&mut io::stdin().lock()) {
            let _ = pages.send(page);
        }
        std::process::exit(0);
    });
    let source = Source::open(kind, bytes);
    let mut out = io::stdout().lock();
    for page in wanted {
        let result = source.as_ref().map_err(|problem| *problem);
        out.write_all(&encode(result.and_then(|source| source.page(page))))?;
        out.flush()?;
    }
    Ok(())
}

fn read_number(input: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_file(input: &mut impl Read) -> io::Result<(Kind, Vec<u8>)> {
    let mut kind = [0];
    input.read_exact(&mut kind)?;
    let kind = match kind[0] {
        1 => Kind::Image,
        2 => Kind::Pdf,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    let length = read_number(input)?;
    if length > MAX_INPUT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length as usize];
    input.read_exact(&mut bytes)?;
    Ok((kind, bytes))
}

enum Source {
    Image(Vec<u8>),
    Pdf(pdf::Document),
}

impl Source {
    fn open(kind: Kind, bytes: Vec<u8>) -> Result<Self, Problem> {
        match kind {
            Kind::Image => Ok(Self::Image(bytes)),
            Kind::Pdf => Ok(Self::Pdf(pdf::Document::open(&bytes)?)),
        }
    }

    fn page(&self, page: u32) -> Result<Picture, Problem> {
        match self {
            Self::Image(bytes) => decode(bytes),
            Self::Pdf(document) => {
                let rendered = document.render(page, LONGEST)?;
                let image = image::load_from_memory_with_format(&rendered.png, ImageFormat::Png)
                    .map_err(|_| Problem::Unreadable)?;
                Ok(Picture {
                    full_width: rendered.width,
                    full_height: rendered.height,
                    pages: document.pages(),
                    ..picture(image)
                })
            }
        }
    }
}

impl From<PdfError> for Problem {
    fn from(error: PdfError) -> Self {
        match error {
            PdfError::Unreadable => Self::Unreadable,
            PdfError::NeedsPassword => Self::NeedsPassword,
        }
    }
}

fn picture(image: DynamicImage) -> Picture {
    let (full_width, full_height) = image.dimensions();
    let image = if full_width.max(full_height) > LONGEST {
        image.thumbnail(LONGEST, LONGEST)
    } else {
        image
    };
    let image = image.into_rgba8();
    Picture {
        width: image.width(),
        height: image.height(),
        full_width,
        full_height,
        pages: 1,
        rgba: image.into_raw(),
        facts: Vec::new(),
    }
}

/// Reads the first picture of a file. Its contents decide the format, not its name.
fn decode(bytes: &[u8]) -> Result<Picture, Problem> {
    let problem = |error| match error {
        image::ImageError::Limits(_) => Problem::TooLarge,
        _ => Problem::Unreadable,
    };
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(problem)?;
    if decoder.total_bytes() > MAX_MEMORY {
        return Err(Problem::TooLarge);
    }
    let mut facts = vec![(
        "Color".to_owned(),
        color_name(decoder.color_type()).to_owned(),
    )];
    if let Ok(Some(exif)) = decoder.exif_metadata() {
        facts.extend(camera_facts(exif));
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(problem)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Ok(Picture {
        facts,
        ..picture(image)
    })
}

fn color_name(color: ColorType) -> &'static str {
    match (color.has_color(), color.has_alpha()) {
        (true, true) => "RGBA",
        (true, false) => "RGB",
        (false, _) => "Grayscale",
    }
}

fn camera_facts(exif: Vec<u8>) -> Vec<(String, String)> {
    use exif::{In, Tag};
    let Ok(exif) = exif::Reader::new().read_raw(exif) else {
        return Vec::new();
    };
    let useful = [
        ("Camera maker", Tag::Make),
        ("Camera", Tag::Model),
        ("Lens", Tag::LensModel),
        ("Date taken", Tag::DateTimeOriginal),
        ("Exposure time", Tag::ExposureTime),
        ("Aperture", Tag::FNumber),
        ("ISO", Tag::PhotographicSensitivity),
        ("Focal length", Tag::FocalLength),
        ("Orientation", Tag::Orientation),
        ("Software", Tag::Software),
    ];
    let fact = |(name, tag): (&str, Tag)| {
        let field = exif.get_field(tag, In::PRIMARY)?;
        let value = field.display_value().with_unit(&exif).to_string();
        // Text is shown in quotation marks, and lists of texts with commas.
        let value = value.trim_matches(['"', ' ']).trim();
        let value: String = value
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        (!value.is_empty()).then(|| (name.to_owned(), value))
    };
    useful.into_iter().filter_map(fact).collect()
}

fn encode(result: Result<Picture, Problem>) -> Vec<u8> {
    let picture = match result {
        Ok(picture) => picture,
        Err(problem) => return (problem as u32).to_le_bytes().to_vec(),
    };
    let facts: Vec<String> = picture
        .facts
        .iter()
        .map(|(name, value)| format!("{name}\t{value}"))
        .collect();
    let facts = facts.join("\n");
    let mut out = Vec::with_capacity(picture.rgba.len() + facts.len() + 28);
    for number in [
        0,
        picture.width,
        picture.height,
        picture.full_width,
        picture.full_height,
        picture.pages,
        facts.len() as u32,
    ] {
        out.extend_from_slice(&number.to_le_bytes());
    }
    out.extend_from_slice(facts.as_bytes());
    out.extend_from_slice(&picture.rgba);
    out
}

// The app

/// A running preview process. It ends when this is dropped.
pub struct Worker {
    // `kill_on_drop` is set.
    _child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

impl Worker {
    pub async fn start(kind: Kind, bytes: &[u8]) -> io::Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg(ARGUMENT)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn()?;
        let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        let write = async {
            input.write_u8(kind as u8).await?;
            input.write_u32_le(bytes.len() as u32).await?;
            input.write_all(bytes).await
        };
        tokio::time::timeout(TIMEOUT, write).await??;
        Ok(Self {
            _child: child,
            input,
            output,
        })
    }

    /// Returns one page, counted from zero. A picture has only the first. After an error the process is of
    /// no more use.
    pub async fn page(&mut self, page: u32) -> Result<Picture, Problem> {
        let answer = async {
            self.input.write_u32_le(page).await?;
            self.input.flush().await?;
            read_answer(&mut self.output).await
        };
        match tokio::time::timeout(TIMEOUT, answer).await {
            Ok(answer) => answer,
            Err(_) => Err(Problem::TooLarge),
        }
    }
}

/// Reads one answer. The other process works on files from outside, so its numbers are checked.
async fn read_answer(output: &mut (impl AsyncReadExt + Unpin)) -> Result<Picture, Problem> {
    match output.read_u32_le().await? {
        0 => {}
        2 => return Err(Problem::TooLarge),
        3 => return Err(Problem::NeedsPassword),
        _ => return Err(Problem::Unreadable),
    }
    let mut header = [0; 6];
    for number in &mut header {
        *number = output.read_u32_le().await?;
    }
    let [width, height, full_width, full_height, pages, facts] = header;
    let sides = 1..=LONGEST;
    if !sides.contains(&width) || !sides.contains(&height) || facts as usize > MAX_FACTS {
        return Err(Problem::Unreadable);
    }
    let mut text = vec![0; facts as usize];
    output.read_exact(&mut text).await?;
    let text = String::from_utf8_lossy(&text);
    let facts = text.lines().filter_map(|line| line.split_once('\t'));
    let facts = facts.map(|(name, value)| (name.to_owned(), value.to_owned()));
    let mut rgba = vec![0; width as usize * height as usize * 4];
    output.read_exact(&mut rgba).await?;
    Ok(Picture {
        width,
        height,
        full_width,
        full_height,
        pages,
        rgba,
        facts: facts.collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut file = Cursor::new(Vec::new());
        let image = DynamicImage::new_rgb8(width, height);
        image.write_to(&mut file, ImageFormat::Png).unwrap();
        file.into_inner()
    }

    fn answer(bytes: &[u8]) -> Result<Picture, Problem> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(read_answer(&mut &*bytes))
    }

    #[test]
    fn large_pictures_become_smaller_and_keep_their_true_size() {
        let picture = decode(&png(4000, 1000)).unwrap();
        assert_eq!((picture.width, picture.height), (1600, 400));
        assert_eq!((picture.full_width, picture.full_height), (4000, 1000));
        assert_eq!(picture.rgba.len(), 1600 * 400 * 4);
        assert_eq!(picture.facts[0].1, "RGB");
        assert_eq!(decode(&png(20, 10)).unwrap().width, 20);
    }

    #[test]
    fn damaged_and_huge_pictures_are_refused() {
        assert_eq!(decode(b"not a picture"), Err(Problem::Unreadable));
        assert_eq!(decode(&png(10, 10)[..40]), Err(Problem::Unreadable));
        // A small file that would need gigabytes.
        let mut bomb = png(10, 10);
        bomb[16..24].copy_from_slice(&[0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF]);
        // The header has a checksum, which is wrong now. Without it the size counts.
        assert!(decode(&bomb).is_err());
        let mut bitmap = b"BM\0\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
        bitmap.extend(60_000u32.to_le_bytes());
        bitmap.extend(60_000u32.to_le_bytes());
        bitmap.extend([1, 0, 24, 0]);
        bitmap.resize(200, 0);
        assert_eq!(decode(&bitmap), Err(Problem::TooLarge));
    }

    #[test]
    fn the_camera_is_named() {
        // An Exif block with one entry: the maker, a text of 6 bytes at offset 26.
        let mut exif = b"II*\0\x08\0\0\0\x01\0".to_vec();
        exif.extend([0x0F, 0x01, 2, 0, 6, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0]);
        exif.extend(b"Canon\0");
        let expected = ("Camera maker".to_owned(), "Canon".to_owned());
        assert_eq!(camera_facts(exif), [expected]);
        assert!(camera_facts(b"nothing".to_vec()).is_empty());
    }

    #[test]
    fn the_request_is_read_back() {
        let mut request = vec![Kind::Pdf as u8];
        request.extend(3u32.to_le_bytes());
        request.extend(b"abc");
        assert_eq!(
            read_file(&mut &*request).unwrap(),
            (Kind::Pdf, b"abc".to_vec())
        );
        assert!(read_file(&mut &request[..6]).is_err());
        assert!(read_file(&mut &[9, 0, 0, 0, 0][..]).is_err());
        assert!(read_file(&mut &[1, 255, 255, 255, 255][..]).is_err());
    }

    #[test]
    fn answers_are_read_back_and_checked() {
        let mut picture = decode(&png(3, 2)).unwrap();
        picture
            .facts
            .push(("Camera".to_owned(), "X 100".to_owned()));
        let bytes = encode(Ok(picture.clone()));
        assert_eq!(answer(&bytes), Ok(picture));
        for problem in [
            Problem::Unreadable,
            Problem::TooLarge,
            Problem::NeedsPassword,
        ] {
            assert_eq!(answer(&encode(Err(problem))), Err(problem));
        }
        // Cut off, and with a side that is too long.
        assert_eq!(answer(&bytes[..bytes.len() - 1]), Err(Problem::Unreadable));
        let mut wrong = bytes.clone();
        wrong[4..8].copy_from_slice(&100_000u32.to_le_bytes());
        assert_eq!(answer(&wrong), Err(Problem::Unreadable));
    }
}
