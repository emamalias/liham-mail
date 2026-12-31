//! A small picture of a file: the first page of a PDF, a photo, or the
//! start of a text. What a file is, is read from the file and not from its name.

use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use image::ImageDecoder as _;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Result, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

/// Larger than mail can carry, so nobody misses these.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PIXELS: u64 = 120_000_000;
/// What one picture may take while it is decoded.
const MAX_MEMORY: u64 = 400 * 1024 * 1024;
const TEXT: usize = 4096;

#[derive(Debug, PartialEq)]
pub enum Preview {
    /// Opaque BGRA. `pages` is only known for documents.
    Picture {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        pages: Option<usize>,
    },
    Text(String),
    /// A document that needs a password.
    Locked,
    Empty,
    /// A kind we can't draw, or a damaged file.
    Unknown,
}

/// Fits in `width` by `height` pixels. Takes a while, so call it off the
/// interface thread. Fails only when the file can't be read.
pub fn preview(path: &Path, width: u32, height: u32) -> Result<Preview> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    draw(file, size, width, height)
}

/// The same for a file in memory, such as one from a received email.
pub fn preview_bytes(data: &[u8], width: u32, height: u32) -> Preview {
    draw(Cursor::new(data), data.len() as u64, width, height).unwrap_or(Preview::Unknown)
}

fn draw(mut file: impl Read + Seek, size: u64, width: u32, height: u32) -> Result<Preview> {
    let mut start = Vec::with_capacity(TEXT);
    file.by_ref().take(TEXT as u64).read_to_end(&mut start)?;
    if start.is_empty() {
        return Ok(Preview::Empty);
    }
    if size > MAX_BYTES {
        return Ok(Preview::Unknown);
    }
    file.rewind()?;
    // Some writers put a few bytes before the header.
    if start[..start.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
        let mut data = Vec::with_capacity(size as usize);
        file.take(MAX_BYTES).read_to_end(&mut data)?;
        return Ok(guarded(|| page(data, width, height)));
    }
    if let Ok(format) = image::guess_format(&start) {
        return Ok(guarded(|| picture(BufReader::new(file), format, width, height).unwrap_or(Preview::Unknown)));
    }
    Ok(text(&start).map_or(Preview::Unknown, Preview::Text))
}

/// A broken file may trip a decoder; that must not take the program along.
fn guarded(f: impl FnOnce() -> Preview) -> Preview {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(Preview::Unknown)
}

fn page(data: Vec<u8>, width: u32, height: u32) -> Preview {
    let pdf = match Pdf::new(data) {
        Ok(pdf) => pdf,
        Err(LoadPdfError::Decryption(_)) => return Preview::Locked,
        Err(_) => return Preview::Unknown,
    };
    let Some(first) = pdf.pages().first() else { return Preview::Unknown };
    let (w, h) = first.render_dimensions();
    let scale = (width as f32 / w).min(height as f32 / h);
    if !scale.is_finite() || w * scale < 1. || h * scale < 1. {
        return Preview::Unknown;
    }
    let settings = PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE };
    let drawn = hayro::render(first, &RenderCache::new(), &Default::default(), &RenderSettings::default(), &settings);
    let pixels = drawn.data().iter().flat_map(|p| [p.b, p.g, p.r, 255]).collect();
    Preview::Picture { width: drawn.width().into(), height: drawn.height().into(), pixels, pages: Some(pdf.pages().len()) }
}

fn picture(data: BufReader<impl Read + Seek>, format: image::ImageFormat, width: u32, height: u32) -> image::ImageResult<Preview> {
    let mut decoder = image::ImageReader::with_format(data, format).into_decoder()?;
    let (w, h) = decoder.dimensions();
    if w as u64 * h as u64 > MAX_PIXELS || decoder.total_bytes() > MAX_MEMORY {
        return Ok(Preview::Unknown);
    }
    // Phones store photos on their side and say so.
    let turned = decoder.orientation()?;
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(turned);
    if image.width() > width || image.height() > height {
        image = image.thumbnail(width, height);
    }
    let mut pixels = image.into_rgba8();
    let (width, height) = pixels.dimensions();
    for p in pixels.pixels_mut() {
        // Over white, like the pages.
        let [r, g, b, a] = p.0.map(u32::from);
        let over = |c: u32| ((c * a + 255 * (255 - a)) / 255) as u8;
        p.0 = [over(b), over(g), over(r), 255];
    }
    Ok(Preview::Picture { width, height, pixels: pixels.into_raw(), pages: None })
}

fn text(start: &[u8]) -> Option<String> {
    let start = start.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(start);
    let text = match std::str::from_utf8(start) {
        Ok(t) => t,
        // Only cut off in the middle of a letter.
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&start[..e.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    (!text.contains(|c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0C'))).then(|| text.replace('\r', ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(data: &[u8]) -> Preview {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), data).unwrap();
        preview(file.path(), 100, 100).unwrap()
    }

    /// Two pages of 200 by 100 points, the first one red.
    fn pdf(more: &str) -> Vec<u8> {
        let mut out = String::from("%PDF-1.4\n");
        let mut at = vec![];
        for (i, body) in [
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[3 0 R 4 0 R]/Count 2/MediaBox[0 0 200 100]>>",
            "<</Type/Page/Parent 2 0 R/Contents 5 0 R>>",
            "<</Type/Page/Parent 2 0 R>>",
            "<</Length 26>>stream\n1 0 0 rg 0 0 200 100 re f \nendstream",
        ]
        .iter()
        .enumerate()
        {
            at.push(out.len());
            out += &format!("{} 0 obj{body}endobj\n", i + 1);
        }
        let table = out.len();
        out += "xref\n0 6\n0000000000 65535 f \n";
        at.iter().for_each(|a| out += &format!("{a:010} 00000 n \n"));
        out += &format!("trailer<</Size 6/Root 1 0 R{more}>>\nstartxref\n{table}\n%%EOF");
        out.into_bytes()
    }

    #[test]
    fn first_page_of_a_pdf() {
        let Preview::Picture { width, height, pixels, pages } = of(&pdf("")) else { panic!("not drawn") };
        assert_eq!((width, height, pages), (100, 50, Some(2)));
        assert_eq!(pixels[..4], [0, 0, 255, 255]);
        assert_eq!(of(b"%PDF-1.4\nnothing here"), Preview::Unknown);
        assert_eq!(preview_bytes(&pdf(""), 100, 100), of(&pdf("")));
    }

    /// Anyone can send a PDF, so one made to trip us up must not end the program.
    #[test]
    fn hostile_pdfs_do_no_harm() {
        let deep = 200_000;
        preview_bytes(&pdf(&format!("/X {}{}", "[".repeat(deep), "]".repeat(deep))), 100, 100);
        preview_bytes(&pdf(&"/X<<".repeat(deep)), 100, 100);
        // A page tree and a drawing that contain themselves.
        let text = String::from_utf8(pdf("")).unwrap();
        preview_bytes(text.replace("/Kids[3 0 R 4 0 R]", "/Kids[2 0 R 2 0 R]").as_bytes(), 100, 100);
        let page = "<</Type/Page/Parent 2 0 R/Contents 5 0 R/Resources<</XObject<</F 6 0 R>>>>>>";
        let form = "6 0 obj<</Type/XObject/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</F 6 0 R>>>>/Length 11>>stream\n/F Do /F Do\nendstream endobj\n";
        let itself = text
            .replace("<</Type/Page/Parent 2 0 R/Contents 5 0 R>>", page)
            .replace("1 0 0 rg 0 0 200 100 re f ", "/F Do                     ")
            .replace("xref\n0 6", &format!("{form}xref\n0 6"));
        preview_bytes(itself.as_bytes(), 100, 100);
        // The same without a table, which makes the reader search for objects.
        preview_bytes(itself.replace("startxref", "nothing").as_bytes(), 100, 100);
    }

    #[test]
    fn a_pdf_with_a_password_says_so() {
        let zeros = "0".repeat(64);
        let locked = pdf(&format!("/ID[<00><00>]/Encrypt<</Filter/Standard/V 1/R 2/P -4/O<{zeros}>/U<{zeros}>>>"));
        assert_eq!(of(&locked), Preview::Locked);
    }

    #[test]
    fn pictures_shrink_and_lose_their_transparency() {
        let mut png = vec![];
        image::RgbaImage::from_pixel(400, 200, image::Rgba([0, 0, 0, 0]))
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let Preview::Picture { width, height, pixels, pages } = of(&png) else { panic!("not drawn") };
        assert_eq!((width, height, pages), (100, 50, None));
        assert!(pixels.iter().all(|p| *p == 255));
        assert_eq!(of(&png[..60]), Preview::Unknown);
    }

    #[test]
    fn text_is_told_from_other_data() {
        assert_eq!(of("één\r\ntwee".as_bytes()), Preview::Text("één\ntwee".into()));
        assert_eq!(of(b"PK\x03\x04\x00\x00"), Preview::Unknown);
        assert_eq!(of(b""), Preview::Empty);
        // The cut after 4096 bytes lands inside a letter.
        assert!(matches!(of(format!("a{}", "é".repeat(4000)).as_bytes()), Preview::Text(t) if t.ends_with('é')));
        assert!(preview(Path::new("/nowhere/at/all"), 9, 9).is_err());
    }
}
