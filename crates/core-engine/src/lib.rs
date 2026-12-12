//! Platform-agnostic PDF engine shared by the desktop app (Tauri) and the server (Axum).
pub mod annots;
pub mod docx;
pub mod edit;
pub mod jobs;
pub mod secure;
pub mod ocr;
pub mod office;
use std::{
    io::Cursor,
    path::{Path, PathBuf},
};

use anyhow::{bail, ensure, Context, Result};
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
    /// Clockwise /Rotate in degrees; width/height are as displayed (after rotation).
    pub rotation: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocInfo {
    pub page_count: usize,
    pub title: Option<String>,
    pub pages: Vec<PageSize>,
}

/// An input file (PDF or image) and the display name used for auto-bookmarks.
#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    pub path: PathBuf,
    pub name: String,
}

/// One output page: page `index` (0-based) of `sources[src]`, rotated clockwise by `rotation` degrees.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PageRef {
    pub src: usize,
    pub index: u16,
    #[serde(default)]
    pub rotation: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SplitMode {
    /// "1-5, 8, 12-20": one output file per comma-separated part (1-based).
    Ranges { ranges: String },
    Every { n: usize },
    MaxSize { bytes: u64 },
    /// One output file per top-level bookmark.
    Bookmarks,
}

pub struct Engine {
    pdfium: Pdfium,
}

impl Engine {
    /// Looks for libpdfium in: $PDFIUM_LIB_DIR, next to the executable, the .app Frameworks
    /// folder, the repo's vendor/pdfium/lib (dev), then the system library path.
    pub fn new() -> Result<Self> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(d) = std::env::var_os("PDFIUM_LIB_DIR") {
            dirs.push(d.into());
        }
        if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
            dirs.push(d.join("../Frameworks"));
            dirs.push(d);
        }
        dirs.push(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../vendor/pdfium/lib")));

        let bindings = dirs
            .iter()
            .find_map(|d| Pdfium::bind_to_library(Pdfium::pdfium_platform_library_name_at_path(d)).ok())
            .map(Ok)
            .unwrap_or_else(Pdfium::bind_to_system_library)
            .context("PDFium library not found: run scripts/fetch-pdfium.sh or set PDFIUM_LIB_DIR")?;
        Ok(Self { pdfium: Pdfium::new(bindings) })
    }

    /// Opens a PDF, or wraps an image (PNG/JPEG/…, sniffed by content) as a one-page PDF.
    fn load<'a>(&'a self, path: &Path) -> Result<PdfDocument<'a>> {
        let reader = image::ImageReader::open(path)
            .and_then(|r| r.with_guessed_format())
            .with_context(|| format!("cannot open {}", path.display()))?;
        if reader.format().is_some() {
            return self.image_to_pdf(&reader.decode()?);
        }
        self.pdfium
            .load_pdf_from_file(path, None)
            .with_context(|| format!("not a readable PDF or image: {}", path.display()))
    }

    /// True when the file is a PDF that needs a password to open.
    pub fn needs_password(&self, path: &Path) -> bool {
        matches!(
            self.pdfium.load_pdf_from_file(path, None),
            Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError))
        )
    }

    fn load_bytes<'a>(&'a self, pdf: &'a [u8]) -> Result<PdfDocument<'a>> {
        Ok(self.pdfium.load_pdf_from_byte_slice(pdf, None)?)
    }

    /// Places `rows`×`cols` pages onto each new `width`×`height` page (handouts).
    pub fn nup(&self, pdf: &[u8], rows: u8, cols: u8, width: f32, height: f32) -> Result<Vec<u8>> {
        if (rows, cols) == (1, 1) {
            return self.refit(pdf, width, height); // PDFium's 1×1 N-up copies pages unscaled
        }
        let doc = self.load_bytes(pdf)?;
        let out = doc.pages().tile_into_new_document(rows, cols, PdfPagePaperSize::Custom(PdfPoints::new(width), PdfPoints::new(height)))?;
        Ok(out.save_to_bytes()?)
    }

    /// Scales and centres every page onto a `width`×`height` page.
    // shortcut: assumes MediaBox starts at 0,0 and leaves annotations in place (true for converter output).
    pub fn refit(&self, pdf: &[u8], width: f32, height: f32) -> Result<Vec<u8>> {
        let doc = self.load_bytes(pdf)?;
        for mut page in doc.pages().iter() {
            let (pw, ph) = (page.width().value, page.height().value);
            let s = (width / pw).min(height / ph);
            let (dx, dy) = ((width - pw * s) / 2.0, (height - ph * s) / 2.0);
            page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
            for mut object in page.objects().iter() {
                object.transform(s, 0.0, 0.0, s, dx, dy)?;
            }
            let rect = PdfRect::new_from_values(0.0, 0.0, height, width);
            page.boundaries_mut().set_media(rect)?;
            page.boundaries_mut().set_crop(rect)?;
            page.regenerate_content()?;
        }
        Ok(doc.save_to_bytes()?)
    }

    fn image_to_pdf(&self, img: &image::DynamicImage) -> Result<PdfDocument<'_>> {
        // Longest side = A4 long edge (842pt), aspect ratio kept.
        let scale = 842.0 / img.width().max(img.height()) as f32;
        let (w, h) = (PdfPoints::new(img.width() as f32 * scale), PdfPoints::new(img.height() as f32 * scale));
        let mut doc = self.pdfium.create_new_pdf()?;
        let object = PdfPageImageObject::new_with_size(&doc, img, w, h)?;
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::Custom(w, h))?;
        page.objects_mut().add_image_object(object)?;
        Ok(doc)
    }

    pub fn info(&self, path: &Path) -> Result<DocInfo> {
        let doc = self.load(path)?;
        let pages: Vec<PageSize> = doc
            .pages()
            .iter()
            .map(|p| PageSize { width: p.width().value, height: p.height().value, rotation: p.rotation().map(degrees).unwrap_or(0) })
            .collect();
        let title = doc
            .metadata()
            .get(PdfDocumentMetadataTagType::Title)
            .map(|t| t.value().to_owned())
            .filter(|t| !t.is_empty());
        Ok(DocInfo { page_count: pages.len(), title, pages })
    }

    /// Renders one page (0-based) to PNG, scaled to `width` pixels.
    pub fn render_png(&self, path: &Path, index: u16, width: u16) -> Result<Vec<u8>> {
        let doc = self.load(path)?;
        let page = doc.pages().get(index as _).with_context(|| format!("page {index} out of range"))?;
        let cfg = PdfRenderConfig::new()
            .set_target_width(width as _)
            .render_form_data(true)
            .render_annotations(true);
        let bitmap = page.render_with_config(&cfg)?;
        let img = image::RgbaImage::from_raw(bitmap.width() as u32, bitmap.height() as u32, bitmap.as_rgba_bytes())
            .context("unexpected bitmap size")?;
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;
        Ok(png)
    }

    /// Builds a new PDF from pages of any sources: covers merge, reorder, rotate, delete,
    /// duplicate and insert-from-other-file. With `bookmarks`, adds one outline entry per source run.
    pub fn compose(&self, sources: &[Source], pages: &[PageRef], bookmarks: bool) -> Result<Vec<u8>> {
        ensure!(!pages.is_empty(), "no pages selected");
        let docs = sources.iter().map(|s| self.load(&s.path)).collect::<Result<Vec<_>>>()?;
        let mut out = self.pdfium.create_new_pdf()?;

        // Import consecutive pages of the same source in one call so shared resources are copied once.
        let mut i = 0;
        while i < pages.len() {
            let first = pages[i];
            let mut last = first.index;
            while i + 1 < pages.len() && pages[i + 1].src == first.src && pages[i + 1].index == last + 1 {
                i += 1;
                last += 1;
            }
            let src = docs.get(first.src).context("invalid source index")?;
            ensure!((last as usize) < src.pages().len() as usize, "page {} out of range in {}", last + 1, sources[first.src].name);
            let dest = out.pages().len();
            out.pages_mut().copy_page_range_from_document(src, first.index..=last, dest)?;
            i += 1;
        }

        for (i, p) in pages.iter().enumerate() {
            if p.rotation.rem_euclid(360) == 0 {
                continue;
            }
            let mut page = out.pages().get(i as _)?;
            page.set_rotation(rotation_from_degrees(degrees(page.rotation()?) + p.rotation)?);
        }

        let bytes = out.save_to_bytes()?;
        let marks: Vec<(String, usize)> = pages
            .iter()
            .enumerate()
            .filter(|(i, p)| *i == 0 || pages[i - 1].src != p.src)
            .map(|(i, p)| (bookmark_title(&sources[p.src].name), i))
            .collect();
        if bookmarks && sources.len() > 1 {
            add_outline(&bytes, &marks)
        } else {
            Ok(bytes)
        }
    }

    pub fn split(&self, source: &Source, mode: &SplitMode) -> Result<Vec<Vec<u8>>> {
        let page_count = self.load(&source.path)?.pages().len() as usize;
        let groups = match mode {
            SplitMode::Ranges { ranges } => parse_ranges(ranges, page_count)?,
            SplitMode::Every { n } => {
                ensure!(*n > 0, "N must be at least 1");
                (0..page_count).collect::<Vec<_>>().chunks(*n).map(<[usize]>::to_vec).collect()
            }
            SplitMode::MaxSize { bytes } => {
                // shortcut: sums single-page sizes, which over-counts shared fonts/images, so parts
                // come out smaller than the limit; switch to measuring real parts if that's too conservative.
                let mut groups: Vec<Vec<usize>> = vec![];
                let mut size = 0u64;
                for i in 0..page_count {
                    let page_size = self.compose(std::slice::from_ref(source), &[PageRef { src: 0, index: i as u16, rotation: 0 }], false)?.len() as u64;
                    if groups.is_empty() || size + page_size > *bytes {
                        groups.push(vec![]);
                        size = 0;
                    }
                    groups.last_mut().unwrap().push(i);
                    size += page_size;
                }
                groups
            }
            SplitMode::Bookmarks => {
                let doc = self.load(&source.path)?;
                let bookmarks = doc.bookmarks();
                let root = bookmarks.root().context("this PDF has no bookmarks")?;
                let mut starts: Vec<usize> = std::iter::once(root.clone())
                    .chain(root.iter_siblings())
                    .filter_map(|b| b.destination()?.page_index().ok().map(|p| p as usize))
                    .collect();
                starts.push(0);
                starts.sort_unstable();
                starts.dedup();
                starts.iter().enumerate().map(|(k, &s)| (s..starts.get(k + 1).copied().unwrap_or(page_count)).collect()).collect()
            }
        };
        groups
            .iter()
            .map(|g| {
                let refs: Vec<PageRef> = g.iter().map(|&i| PageRef { src: 0, index: i as u16, rotation: 0 }).collect();
                self.compose(std::slice::from_ref(source), &refs, false)
            })
            .collect()
    }
}

fn degrees(r: PdfPageRenderRotation) -> i32 {
    match r {
        PdfPageRenderRotation::None => 0,
        PdfPageRenderRotation::Degrees90 => 90,
        PdfPageRenderRotation::Degrees180 => 180,
        PdfPageRenderRotation::Degrees270 => 270,
    }
}

fn rotation_from_degrees(d: i32) -> Result<PdfPageRenderRotation> {
    Ok(match d.rem_euclid(360) {
        0 => PdfPageRenderRotation::None,
        90 => PdfPageRenderRotation::Degrees90,
        180 => PdfPageRenderRotation::Degrees180,
        270 => PdfPageRenderRotation::Degrees270,
        _ => bail!("rotation must be a multiple of 90°"),
    })
}

fn bookmark_title(name: &str) -> String {
    Path::new(name).file_stem().map_or(name.to_owned(), |s| s.to_string_lossy().into_owned())
}

fn add_outline(pdf: &[u8], marks: &[(String, usize)]) -> Result<Vec<u8>> {
    let mut doc = lopdf::Document::load_mem(pdf)?;
    let page_ids: Vec<lopdf::ObjectId> = doc.get_pages().into_values().collect();
    for (title, page) in marks {
        doc.add_bookmark(lopdf::Bookmark::new(title.clone(), [0.0; 3], 0, page_ids[*page]), None);
    }
    if let Some(outline) = doc.build_outline() {
        let catalog = doc.catalog_mut()?;
        catalog.set("Outlines", lopdf::Object::Reference(outline));
        catalog.set("PageMode", lopdf::Object::Name(b"UseOutlines".to_vec()));
    }
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

/// `dir/stem.ext`, or `dir/stem-2.ext`, `-3`… if taken: outputs never overwrite user files.
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    path
}

/// Parses "1-5, 8, 12-20" (1-based, inclusive) into 0-based page groups, one per part.
pub fn parse_ranges(spec: &str, page_count: usize) -> Result<Vec<Vec<usize>>> {
    let groups = spec
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|part| {
            let (a, b) = part.split_once('-').unwrap_or((part, part));
            let parse = |s: &str| s.trim().parse::<usize>().with_context(|| format!("invalid range \"{part}\""));
            let (a, b) = (parse(a)?, parse(b)?);
            ensure!(a >= 1 && a <= b && b <= page_count, "range \"{part}\" outside 1-{page_count}");
            Ok((a - 1..b).collect())
        })
        .collect::<Result<Vec<Vec<usize>>>>()?;
    ensure!(!groups.is_empty(), "no page range given");
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal PDF without xref (PDFium repairs it); one page per MediaBox.
    fn tiny_pdf(name: &str, sizes: &[(u32, u32)]) -> Source {
        let mut s = String::from("%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n");
        let kids: Vec<String> = (0..sizes.len()).map(|i| format!("{} 0 R", i + 3)).collect();
        s += &format!("2 0 obj<</Type/Pages/Kids[{}]/Count {}>>endobj\n", kids.join(" "), sizes.len());
        for (i, (w, h)) in sizes.iter().enumerate() {
            s += &format!("{} 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 {w} {h}]>>endobj\n", i + 3);
        }
        s += "trailer<</Root 1 0 R>>\n%%EOF";
        let path = std::env::temp_dir().join(format!("core-engine-{name}.pdf"));
        std::fs::write(&path, s).unwrap();
        Source { path, name: format!("{name}.pdf") }
    }

    fn sizes(engine: &Engine, pdf: &[u8]) -> Vec<(f32, f32)> {
        let path = std::env::temp_dir().join("core-engine-out.pdf");
        std::fs::write(&path, pdf).unwrap();
        engine.info(&path).unwrap().pages.iter().map(|p| (p.width, p.height)).collect()
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_ranges("1-3, 5,7-7", 9).unwrap(), vec![vec![0, 1, 2], vec![4], vec![6]]);
        assert!(parse_ranges("0-2", 9).is_err());
        assert!(parse_ranges("3-1", 9).is_err());
        assert!(parse_ranges("8-10", 9).is_err());
        assert!(parse_ranges(" , ", 9).is_err());
        assert!(parse_ranges("a", 9).is_err());
    }

    /// PDFium may only be initialised once per process, so all tests share one engine.
    pub(crate) fn shared() -> std::sync::Arc<std::sync::Mutex<Engine>> {
        static ENGINE: std::sync::OnceLock<std::sync::Arc<std::sync::Mutex<Engine>>> = std::sync::OnceLock::new();
        ENGINE.get_or_init(|| std::sync::Arc::new(std::sync::Mutex::new(Engine::new().unwrap()))).clone()
    }

    /// A one-page A4 PDF with Helvetica text lines at (x, y-from-bottom, size).
    pub(crate) fn text_pdf(engine: &Engine, name: &str, lines: &[(f32, f32, f32, &str)]) -> Source {
        let mut doc = engine.pdfium.create_new_pdf().unwrap();
        let font = doc.fonts_mut().helvetica();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4()).unwrap();
        for &(x, y, size, text) in lines {
            page.objects_mut().create_text_object(PdfPoints::new(x), PdfPoints::new(y), text, font, PdfPoints::new(size)).unwrap();
        }
        let path = std::env::temp_dir().join(format!("core-engine-{name}.pdf"));
        std::fs::write(&path, doc.save_to_bytes().unwrap()).unwrap();
        Source { path, name: format!("{name}.pdf") }
    }

    #[test]
    fn pdfium_ops() {
        let engine = shared();
        let engine = engine.lock().unwrap();
        let a = tiny_pdf("a", &[(200, 300), (210, 310), (220, 320)]);
        let b = tiny_pdf("b", &[(400, 500)]);

        let info = engine.info(&a.path).unwrap();
        assert_eq!(info.page_count, 3);
        let png = engine.render_png(&a.path, 0, 100).unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().height(), 150);
        assert!(engine.render_png(&a.path, 5, 100).is_err());

        // Merge + reorder + duplicate + delete (a page 1 dropped) + rotate.
        let p = |src, index, rotation| PageRef { src, index, rotation };
        let out = engine
            .compose(&[a.clone(), b.clone()], &[p(0, 2, 0), p(1, 0, 90), p(0, 0, 0), p(0, 0, -90)], true)
            .unwrap();
        // Rotated pages report swapped sizes.
        assert_eq!(sizes(&engine, &out), vec![(220.0, 320.0), (500.0, 400.0), (200.0, 300.0), (300.0, 200.0)]);
        let outline = lopdf::Document::load_mem(&out).unwrap();
        assert!(outline.catalog().unwrap().get(b"Outlines").is_ok());
        assert!(engine.compose(&[a.clone()], &[p(0, 9, 0)], false).is_err());
        assert!(engine.compose(&[a.clone()], &[p(0, 0, 45)], false).is_err());

        let parts = engine.split(&a, &SplitMode::Every { n: 2 }).unwrap();
        assert_eq!(parts.iter().map(|p| sizes(&engine, p).len()).collect::<Vec<_>>(), vec![2, 1]);
        let parts = engine.split(&a, &SplitMode::Ranges { ranges: "3, 1-2".into() }).unwrap();
        assert_eq!(sizes(&engine, &parts[0]), vec![(220.0, 320.0)]);
        let parts = engine.split(&a, &SplitMode::MaxSize { bytes: 1 }).unwrap();
        assert_eq!(parts.len(), 3);

        // Split by bookmarks round-trips the merge outline: one part per source.
        let merged = std::env::temp_dir().join("core-engine-merged.pdf");
        std::fs::write(&merged, engine.compose(&[a.clone(), b.clone()], &[p(0, 0, 0), p(0, 1, 0), p(1, 0, 0)], true).unwrap()).unwrap();
        let parts = engine.split(&Source { path: merged, name: "m.pdf".into() }, &SplitMode::Bookmarks).unwrap();
        assert_eq!(parts.iter().map(|p| sizes(&engine, p).len()).collect::<Vec<_>>(), vec![2, 1]);
        assert!(engine.split(&a, &SplitMode::Bookmarks).is_err());

        // Images become one-page PDFs scaled to 842pt on the long side.
        let img_path = std::env::temp_dir().join("core-engine-img.png");
        image::RgbaImage::from_pixel(400, 200, image::Rgba([255, 0, 0, 255])).save(&img_path).unwrap();
        let info = engine.info(&img_path).unwrap();
        assert_eq!((info.pages[0].width.round(), info.pages[0].height.round()), (842.0, 421.0));
    }
}
