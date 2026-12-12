//! PDF → DOCX. Text comes from PDFium (or OCR for scanned pages) and is written as raw OOXML.
//! Layout mode pins every line and image to its PDF position (frames/anchors);
//! flowing mode rebuilds paragraphs so the text is easy to edit.
use std::io::{Cursor, Write};

use anyhow::{Context, Result};
use pdfium_render::prelude::*;
use serde::Deserialize;

use crate::{ocr::OcrProvider, parse_ranges, Engine};

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OcrMode {
    #[default]
    Auto,
    Off,
    Force,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DocxOptions {
    /// true: layout-preserving, false: flowing text.
    pub layout: bool,
    /// "1-5, 8"; all pages when empty.
    pub pages: Option<String>,
    pub ocr: OcrMode,
    pub langs: Vec<String>,
}

impl Default for DocxOptions {
    fn default() -> Self {
        Self { layout: true, pages: None, ocr: OcrMode::Auto, langs: vec!["id".into(), "en".into()] }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Run {
    text: String,
    size: f32,
    bold: bool,
    italic: bool,
    color: [u8; 3],
    font: String,
}

/// One line of text; coordinates in points from the page's top-left.
#[derive(Debug, Clone)]
struct Line {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    runs: Vec<Run>,
}

struct Picture {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    png: Vec<u8>,
}

struct PageContent {
    width: f32,
    height: f32,
    lines: Vec<Line>,
    pictures: Vec<Picture>,
}

/// Strips subset prefix ("ABCDEF+Arial-BoldMT" → "Arial") so Word can substitute a local font.
fn family(name: &str) -> String {
    let name = name.split_once('+').map_or(name, |(_, n)| n);
    let base = name.split(['-', ',']).next().unwrap_or(name);
    base.trim_end_matches("MT").trim_end_matches("PS").to_owned()
}

impl Engine {
    /// `progress` gets 0..1 after every page and returns false to cancel.
    pub fn pdf_to_docx(&self, path: &std::path::Path, opts: &DocxOptions, ocr: &dyn OcrProvider, progress: &dyn Fn(f32) -> bool) -> Result<Vec<u8>> {
        let doc = self.load(path)?;
        let count = doc.pages().len() as usize;
        let pages: Vec<usize> = match opts.pages.as_deref().map(str::trim) {
            Some(r) if !r.is_empty() => parse_ranges(r, count)?.concat(),
            _ => (0..count).collect(),
        };
        let mut contents = Vec::with_capacity(pages.len());
        for (n, &i) in pages.iter().enumerate() {
            let page = doc.pages().get(i as _)?;
            contents.push(extract_page(&page, opts, ocr).with_context(|| format!("page {}", i + 1))?);
            anyhow::ensure!(progress((n + 1) as f32 / pages.len() as f32), "cancelled");
        }
        write_docx(&contents, opts.layout)
    }
}

fn extract_page(page: &PdfPage, opts: &DocxOptions, ocr: &dyn OcrProvider) -> Result<PageContent> {
    let (width, height) = (page.width().value, page.height().value);
    let text = page.text()?;
    let char_count = text.chars().len() as usize;

    let mut pictures = Vec::new();
    let mut image_area = 0.0;
    for object in page.objects().iter() {
        let Some(image) = object.as_image_object() else { continue };
        let b = object.bounds()?.to_rect();
        let (w, h) = (b.width().value, b.height().value);
        if w < 8.0 || h < 8.0 {
            continue;
        }
        image_area += w * h;
        if let Ok(img) = image.get_raw_image() {
            // shortcut: re-encodes every picture as PNG (bigger than the source JPEG); keep the original stream if size matters.
            let img = if img.width() > 2000 { img.resize(2000, 2000, image::imageops::FilterType::Triangle) } else { img };
            let mut png = Vec::new();
            img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;
            pictures.push(Picture { x: b.left().value, y: height - b.top().value, w, h, png });
        }
    }

    let scanned = char_count < 20 && image_area > 0.5 * width * height;
    if opts.ocr == OcrMode::Force || (opts.ocr == OcrMode::Auto && scanned) {
        let bitmap = page.render_with_config(&PdfRenderConfig::new().set_target_width(2000))?;
        let img = image::RgbaImage::from_raw(bitmap.width() as u32, bitmap.height() as u32, bitmap.as_rgba_bytes()).context("bitmap")?;
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;
        let lines = ocr
            .recognize(&png, &opts.langs)?
            .into_iter()
            .map(|l| {
                let h = l.h * height;
                Line {
                    x: l.x * width,
                    y: l.y * height,
                    w: l.w * width,
                    h,
                    runs: vec![Run { text: l.text, size: (h * 0.75).clamp(4.0, 72.0), bold: false, italic: false, color: [0; 3], font: "Calibri".into() }],
                }
            })
            .collect();
        // The scan itself is replaced by its text.
        return Ok(PageContent { width, height, lines, pictures: vec![] });
    }

    let mut segments: Vec<Line> = Vec::new();
    for segment in text.segments().iter() {
        let s = segment.text();
        if s.trim().is_empty() {
            continue;
        }
        let b = segment.bounds();
        let chars = segment.chars()?;
        let first = chars.iter().find(|c| c.unicode_char().is_some_and(|ch| !ch.is_whitespace()));
        let run = match first {
            Some(c) => {
                let name = c.font_name();
                let lower = name.to_lowercase();
                let color = c.fill_color().map(|c| [c.red(), c.green(), c.blue()]).unwrap_or([0; 3]);
                Run {
                    text: s,
                    size: c.scaled_font_size().value.max(1.0),
                    bold: lower.contains("bold") || c.font_weight().is_some_and(|w| matches!(w, PdfFontWeight::Weight700Bold | PdfFontWeight::Weight800 | PdfFontWeight::Weight900)),
                    italic: c.font_is_italic() || lower.contains("italic") || lower.contains("oblique"),
                    color,
                    font: family(&name),
                }
            }
            None => continue,
        };
        segments.push(Line { x: b.left().value, y: height - b.top().value, w: b.width().value, h: b.height().value, runs: vec![run] });
    }
    Ok(PageContent { width, height, lines: merge_lines(segments), pictures })
}

/// Joins segments sitting on the same baseline into one line, left to right.
fn merge_lines(mut segments: Vec<Line>) -> Vec<Line> {
    segments.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut rows: Vec<Vec<Line>> = Vec::new();
    for s in segments {
        match rows.last_mut() {
            Some(row) if (row[0].y - s.y).abs() < 0.4 * row[0].h.min(s.h) => row.push(s),
            _ => rows.push(vec![s]),
        }
    }
    rows.into_iter()
        .map(|mut row| {
            row.sort_by(|a, b| a.x.total_cmp(&b.x));
            let mut it = row.into_iter();
            let mut line = it.next().unwrap();
            for s in it {
                let gap = s.x - (line.x + line.w);
                let tail = line.runs.last_mut().unwrap();
                if gap > 0.2 * s.runs[0].size && !tail.text.ends_with(' ') {
                    tail.text.push(' ');
                }
                line.w = (s.x + s.w).max(line.x + line.w) - line.x;
                line.h = line.h.max(s.h);
                line.y = line.y.min(s.y);
                line.runs.extend(s.runs);
            }
            line
        })
        .collect()
}

/// Groups lines into paragraphs: a new paragraph starts on a big vertical gap or an indent change.
fn paragraphs(lines: &[Line]) -> Vec<Vec<Line>> {
    let mut paras: Vec<Vec<Line>> = Vec::new();
    for line in lines {
        let starts_new = match paras.last().and_then(|p| p.last()) {
            None => true,
            Some(prev) => {
                let gap = line.y - (prev.y + prev.h);
                gap > 0.8 * prev.h || gap < -0.5 * prev.h || (line.x - prev.x).abs() > 2.0 * line.runs[0].size
            }
        };
        if starts_new {
            paras.push(vec![line.clone()]);
        } else {
            paras.last_mut().unwrap().push(line.clone());
        }
    }
    paras
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push(' '),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

const TW: f32 = 20.0; // twips per point
const EMU: f32 = 12700.0; // EMUs per point

fn run_xml(r: &Run) -> String {
    let font = esc(&r.font);
    format!(
        r#"<w:r><w:rPr><w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:cs="{font}"/>{}{}<w:color w:val="{:02X}{:02X}{:02X}"/><w:sz w:val="{}"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r>"#,
        if r.bold { "<w:b/>" } else { "" },
        if r.italic { "<w:i/>" } else { "" },
        r.color[0],
        r.color[1],
        r.color[2],
        (r.size * 2.0).round() as u32,
        esc(&r.text)
    )
}

fn picture_xml(p: &Picture, rel: usize, anchored: bool) -> String {
    let (cx, cy) = ((p.w * EMU) as i64, (p.h * EMU) as i64);
    let graphic = format!(
        r#"<a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:nvPicPr><pic:cNvPr id="{rel}" name="image{rel}.png"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rIdImg{rel}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic>"#
    );
    let doc_pr = format!(r#"<wp:docPr id="{rel}" name="Picture {rel}"/><wp:cNvGraphicFramePr/>"#);
    let drawing = if anchored {
        format!(
            r#"<wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="{rel}" behindDoc="1" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>{}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>{}</wp:posOffset></wp:positionV><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapNone/>{doc_pr}{graphic}</wp:anchor>"#,
            (p.x * EMU) as i64,
            (p.y * EMU) as i64
        )
    } else {
        format!(r#"<wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/>{doc_pr}{graphic}</wp:inline>"#)
    };
    format!("<w:p><w:r><w:drawing>{drawing}</w:drawing></w:r></w:p>")
}

fn sect_xml(width: f32, height: f32, margin: f32) -> String {
    let m = (margin * TW) as u32;
    format!(
        r#"<w:sectPr><w:pgSz w:w="{}" w:h="{}"{}/><w:pgMar w:top="{m}" w:right="{m}" w:bottom="{m}" w:left="{m}" w:header="0" w:footer="0" w:gutter="0"/></w:sectPr>"#,
        (width * TW) as u32,
        (height * TW) as u32,
        if width > height { r#" w:orient="landscape""# } else { "" }
    )
}

fn write_docx(pages: &[PageContent], layout: bool) -> Result<Vec<u8>> {
    let mut body = String::new();
    let mut media: Vec<&[u8]> = Vec::new();
    for (n, page) in pages.iter().enumerate() {
        let last = n + 1 == pages.len();
        if layout {
            for p in &page.pictures {
                media.push(&p.png);
                body += &picture_xml(p, media.len(), true);
            }
            for line in &page.lines {
                // Frames get some slack so substituted fonts don't wrap the line.
                let w = (line.w * 1.15 + 4.0).min(page.width - line.x).max(line.w);
                body += &format!(
                    r#"<w:p><w:pPr><w:framePr w:w="{}" w:hAnchor="page" w:vAnchor="page" w:x="{}" w:y="{}" w:wrap="around"/><w:spacing w:before="0" w:after="0" w:line="{}" w:lineRule="exact"/></w:pPr>{}</w:p>"#,
                    (w * TW) as i32,
                    (line.x * TW) as i32,
                    (line.y * TW) as i32,
                    (line.h.max(1.0) * TW) as i32,
                    line.runs.iter().map(run_xml).collect::<String>()
                );
            }
            if !last {
                body += &format!("<w:p><w:pPr>{}</w:pPr></w:p>", sect_xml(page.width, page.height, 0.0));
            }
        } else {
            // Reading order: pictures and paragraphs interleaved by their top edge.
            let mut items: Vec<(f32, String)> = paragraphs(&page.lines)
                .into_iter()
                .map(|para| {
                    let mut runs: Vec<Run> = Vec::new();
                    for (i, line) in para.iter().enumerate() {
                        for r in &line.runs {
                            runs.push(r.clone());
                        }
                        if i + 1 < para.len() {
                            let tail = runs.last_mut().unwrap();
                            // Re-join words hyphenated across lines.
                            if tail.text.ends_with('-') && !tail.text.ends_with(" -") {
                                tail.text.pop();
                            } else if !tail.text.ends_with(' ') {
                                tail.text.push(' ');
                            }
                        }
                    }
                    (para[0].y, format!(r#"<w:p><w:pPr><w:spacing w:after="120"/></w:pPr>{}</w:p>"#, runs.iter().map(run_xml).collect::<String>()))
                })
                .collect();
            for p in &page.pictures {
                media.push(&p.png);
                items.push((p.y, picture_xml(p, media.len(), false)));
            }
            items.sort_by(|a, b| a.0.total_cmp(&b.0));
            body.extend(items.into_iter().map(|(_, xml)| xml));
            if !last {
                body += r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#;
            }
        }
    }
    let first = pages.first();
    let (w, h) = first.map_or((595.0, 842.0), |p| (p.width, p.height));
    let final_sect = if layout {
        let last = pages.last().map_or((w, h), |p| (p.width, p.height));
        sect_xml(last.0, last.1, 0.0)
    } else {
        sect_xml(w, h, 72.0)
    };

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><w:body>{body}{final_sect}</w:body></w:document>"#
    );
    let rels: String = (1..=media.len())
        .map(|i| format!(r#"<Relationship Id="rIdImg{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image{i}.png"/>"#))
        .collect();

    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut file = |name: &str, data: &[u8]| -> Result<()> {
        zip.start_file(name, opts)?;
        zip.write_all(data)?;
        Ok(())
    };
    file(
        "[Content_Types].xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
    )?;
    file(
        "_rels/.rels",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
    )?;
    file(
        "word/_rels/document.xml.rels",
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#).as_bytes(),
    )?;
    file("word/document.xml", document.as_bytes())?;
    for (i, png) in media.iter().enumerate() {
        file(&format!("word/media/image{}.png", i + 1), png)?;
    }
    Ok(zip.finish()?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{shared, text_pdf};

    fn document_xml(docx: &[u8]) -> String {
        let mut zip = zip::ZipArchive::new(Cursor::new(docx)).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("word/document.xml").unwrap(), &mut xml).unwrap();
        xml
    }

    struct NoOcr;
    impl OcrProvider for NoOcr {
        fn name(&self) -> &'static str {
            "none"
        }
        fn recognize(&self, _: &[u8], _: &[String]) -> Result<Vec<crate::ocr::OcrLine>> {
            anyhow::bail!("OCR must not run on a text page")
        }
    }

    #[test]
    fn text_pdf_to_docx() {
        let engine = shared();
        let engine = engine.lock().unwrap();
        let src = text_pdf(&engine, "docx", &[(72.0, 760.0, 20.0, "Laporan Tahunan"), (72.0, 700.0, 11.0, "Baris pertama paragraf"), (72.0, 686.0, 11.0, "dan baris kedua.")]);
        let all = |_: f32| true;

        let layout = document_xml(&engine.pdf_to_docx(&src.path, &DocxOptions::default(), &NoOcr, &all).unwrap());
        assert!(layout.contains("Laporan Tahunan") && layout.contains("w:framePr"), "{layout}");
        assert!(layout.contains(r#"w:sz w:val="40""#), "20pt title keeps its size");

        let flowing = DocxOptions { layout: false, ..Default::default() };
        let flow = document_xml(&engine.pdf_to_docx(&src.path, &flowing, &NoOcr, &all).unwrap());
        assert!(!flow.contains("w:framePr"));
        // The two body lines are one paragraph.
        assert!(flow.contains("Baris pertama paragraf </w:t></w:r><w:r>") || flow.contains("Baris pertama paragraf dan"), "{flow}");
        assert_eq!(flow.matches("<w:p>").count(), 2, "{flow}");

        assert!(engine.pdf_to_docx(&src.path, &DocxOptions { pages: Some("2".into()), ..Default::default() }, &NoOcr, &all).is_err());
        assert!(engine.pdf_to_docx(&src.path, &DocxOptions::default(), &NoOcr, &|_| false).is_err(), "cancel stops the job");
    }

    /// Renders a text page to an image (a "scan") and checks the platform OCR reads it back.
    #[cfg(target_os = "macos")]
    #[test]
    fn scanned_page_uses_ocr() {
        let engine = shared();
        let engine = engine.lock().unwrap();
        let src = text_pdf(&engine, "scan", &[(72.0, 700.0, 36.0, "Surat Keterangan"), (72.0, 640.0, 24.0, "Nomor 123 tahun 2026")]);
        let scan = std::env::temp_dir().join("core-engine-scan.png");
        std::fs::write(&scan, engine.render_png(&src.path, 0, 1400).unwrap()).unwrap();

        let ocr = crate::ocr::default_provider();
        let xml = document_xml(&engine.pdf_to_docx(&scan, &DocxOptions::default(), ocr.as_ref(), &|_| true).unwrap());
        assert!(xml.contains("Surat Keterangan"), "{xml}");
        assert!(xml.contains("123"), "{xml}");
    }

    fn line(x: f32, y: f32, text: &str) -> Line {
        Line { x, y, w: 50.0, h: 12.0, runs: vec![Run { text: text.into(), size: 12.0, bold: false, italic: false, color: [0; 3], font: "Arial".into() }] }
    }

    #[test]
    fn grouping() {
        let lines = merge_lines(vec![line(100.0, 10.0, "dunia"), line(10.0, 11.0, "Halo"), line(10.0, 30.0, "baris dua")]);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].runs.iter().map(|r| r.text.as_str()).collect::<String>(), "Halo dunia");
        // Close lines form one paragraph, a big gap starts a new one.
        let paras = paragraphs(&[line(10.0, 10.0, "a"), line(10.0, 24.0, "b"), line(10.0, 80.0, "c")]);
        assert_eq!(paras.iter().map(Vec::len).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(family("ABCDEF+Arial-BoldMT"), "Arial");
        assert_eq!(esc("a<b&\u{1}"), "a&lt;b&amp;");
    }
}
