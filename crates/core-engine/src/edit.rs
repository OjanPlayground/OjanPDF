//! Editing pipeline. Content edits (text, images, drawings, redaction, stamps) go through PDFium;
//! annotations and form values through lopdf (`annots.rs`), which also writes their appearance
//! streams so they render the same everywhere and survive flattening.
use std::path::Path;

use anyhow::{Context, Result};
use base64::Engine as _;
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{parse_ranges, Engine};

/// Rectangle in PDF user space (points, origin bottom-left, `y` = bottom edge).
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub(crate) fn pdf(&self) -> PdfRect {
        PdfRect::new_from_values(self.y, self.x, self.y + self.h, self.x + self.w)
    }
    pub(crate) fn from_pdf(r: &PdfRect) -> Self {
        Rect { x: r.left().value, y: r.bottom().value, w: r.width().value, h: r.height().value }
    }
    pub(crate) fn intersects(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
    pub(crate) fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x - 0.01 && o.y >= self.y - 0.01 && o.x + o.w <= self.x + self.w + 0.01 && o.y + o.h <= self.y + self.h + 0.01
    }
    fn contains_point(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

pub type Rgb = [u8; 3];

fn color(c: Rgb, opacity: f32) -> PdfColor {
    PdfColor::new(c[0], c[1], c[2], (opacity.clamp(0.0, 1.0) * 255.0).round() as u8)
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MarkupKind {
    Highlight,
    Underline,
    Strikeout,
    Squiggly,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    Rect,
    Ellipse,
    /// From (x, y) to (x + w, y + h).
    Line,
    Arrow,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum StdFont {
    #[default]
    Helvetica,
    Times,
    Courier,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    TopLeft,
    TopCenter,
    TopRight,
    #[default]
    Center,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum FieldValue {
    Bool(bool),
    Text(String),
}

/// Watermark / header / footer / Bates number on many pages.
/// `text` tokens: `{page}`, `{pages}`, `{date}`, `{bates}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct StampSpec {
    pub text: String,
    /// Base64 PNG/JPEG; used instead of `text` when set.
    pub image: Option<String>,
    pub anchor: Anchor,
    /// Font size, or image width in points.
    pub size: f32,
    pub color: Rgb,
    pub opacity: f32,
    /// Degrees counter-clockwise.
    pub rotation: f32,
    pub margin: f32,
    pub pages: Option<String>,
    pub bates_start: u32,
    pub bates_digits: usize,
}

impl Default for StampSpec {
    fn default() -> Self {
        Self {
            text: String::new(),
            image: None,
            anchor: Anchor::Center,
            size: 48.0,
            color: [128, 128, 128],
            opacity: 0.3,
            rotation: 0.0,
            margin: 36.0,
            pages: None,
            bates_start: 1,
            bates_digits: 6,
        }
    }
}

fn one() -> f32 {
    1.0
}

/// One edit. Page indices are 0-based; `object` / `annotation` indices refer to the
/// document as loaded (see [`Engine::page_objects`]), before any op in the request runs.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    Markup { page: u16, kind: MarkupKind, rects: Vec<Rect>, color: Rgb },
    /// Sticky note; (x, y) is its top-left corner.
    Note { page: u16, x: f32, y: f32, text: String, color: Rgb },
    /// Link to a URL or to a page (0-based).
    Link { page: u16, rect: Rect, url: Option<String>, target_page: Option<u16> },
    Ink { page: u16, strokes: Vec<Vec<[f32; 2]>>, color: Rgb, width: f32, #[serde(default = "one")] opacity: f32 },
    Shape { page: u16, kind: ShapeKind, rect: Rect, stroke: Rgb, fill: Option<Rgb>, width: f32 },
    /// Text box; (x, y) is the top-left corner, lines split on '\n'.
    Text { page: u16, x: f32, y: f32, text: String, size: f32, color: Rgb, #[serde(default)] font: StdFont, #[serde(default)] bold: bool },
    /// Image, signature or stamp; `data` is base64 PNG/JPEG (a data: URL prefix is allowed).
    Image { page: u16, rect: Rect, data: String },
    EditText { page: u16, object: usize, text: String },
    MoveObject { page: u16, object: usize, rect: Rect, #[serde(default)] rotation: f32 },
    DeleteObject { page: u16, object: usize },
    ReplaceImage { page: u16, object: usize, data: String },
    Field { page: u16, annotation: usize, value: FieldValue },
    /// True redaction: content under `rect` is removed from the file, then covered black.
    Redact { page: u16, rect: Rect },
    Stamp(StampSpec),
    Flatten,
}

impl EditOp {
    fn page(&self) -> Option<u16> {
        use EditOp::*;
        match self {
            Markup { page, .. } | Note { page, .. } | Link { page, .. } | Ink { page, .. } | Shape { page, .. } | Text { page, .. }
            | Image { page, .. } | EditText { page, .. } | MoveObject { page, .. } | DeleteObject { page, .. }
            | ReplaceImage { page, .. } | Field { page, .. } | Redact { page, .. } => Some(*page),
            Stamp(_) | Flatten => None,
        }
    }
    fn is_annotation(&self) -> bool {
        matches!(self, EditOp::Markup { .. } | EditOp::Note { .. } | EditOp::Link { .. } | EditOp::Field { .. })
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CompressLevel {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Protect {
    #[serde(default)]
    pub user_password: String,
    #[serde(default)]
    pub owner_password: String,
    #[serde(default = "yes")]
    pub allow_print: bool,
    #[serde(default = "yes")]
    pub allow_copy: bool,
    #[serde(default = "yes")]
    pub allow_edit: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EditRequest {
    pub ops: Vec<EditOp>,
    pub compress: Option<CompressLevel>,
    pub protect: Option<Protect>,
}

/// Something on a page the editor can select: text/image objects and form fields.
#[derive(Debug, Clone, Serialize)]
pub struct PageObject {
    pub index: usize,
    pub kind: &'static str,
    pub rect: Rect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FormField {
    pub annotation: usize,
    pub kind: &'static str,
    pub name: String,
    pub rect: Rect,
    pub value: Option<String>,
    pub checked: Option<bool>,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TextSegment {
    pub rect: Rect,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PageObjects {
    pub objects: Vec<PageObject>,
    pub fields: Vec<FormField>,
    pub segments: Vec<TextSegment>,
}

pub(crate) fn decode_image(data: &str) -> Result<image::DynamicImage> {
    let b64 = data.split_once(',').map_or(data, |(head, rest)| if head.starts_with("data:") { rest } else { data });
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).context("invalid base64 image")?;
    Ok(image::load_from_memory(&bytes).context("unsupported image (use PNG or JPEG)")?)
}

struct Fonts {
    helvetica: PdfFontToken,
    helvetica_bold: PdfFontToken,
    times: PdfFontToken,
    times_bold: PdfFontToken,
    courier: PdfFontToken,
    courier_bold: PdfFontToken,
}

impl Fonts {
    fn new(doc: &mut PdfDocument) -> Self {
        let f = doc.fonts_mut();
        Self {
            helvetica: f.helvetica(),
            helvetica_bold: f.helvetica_bold(),
            times: f.times_roman(),
            times_bold: f.times_bold(),
            courier: f.courier(),
            courier_bold: f.courier_bold(),
        }
    }

    fn pick(&self, font: StdFont, bold: bool) -> PdfFontToken {
        match (font, bold) {
            (StdFont::Helvetica, false) => self.helvetica,
            (StdFont::Helvetica, true) => self.helvetica_bold,
            (StdFont::Times, false) => self.times,
            (StdFont::Times, true) => self.times_bold,
            (StdFont::Courier, false) => self.courier,
            (StdFont::Courier, true) => self.courier_bold,
        }
    }

    /// Closest standard font for an embedded font name.
    fn like(&self, name: &str) -> PdfFontToken {
        let n = name.to_lowercase();
        let family = if n.contains("courier") || n.contains("mono") {
            StdFont::Courier
        } else if n.contains("times") || n.contains("serif") && !n.contains("sans") || n.contains("georgia") || n.contains("garamond") {
            StdFont::Times
        } else {
            StdFont::Helvetica
        };
        self.pick(family, n.contains("bold") || n.contains("black") || n.contains("heavy"))
    }
}

/// A run of text that survives a partial redaction of its text object.
struct Survivor {
    text: String,
    x: f32,
    y: f32,
    size: f32,
}

enum Plan {
    Remove,
    Rewrite { runs: Vec<Survivor>, font: String, color: PdfColor, invisible: bool },
    Blacken(Vec<Rect>),
}

impl Engine {
    /// Lists selectable objects, form fields and text lines of one page (PDF coordinates).
    pub fn page_objects(&self, path: &Path, page_index: u16) -> Result<PageObjects> {
        let doc = self.load(path)?;
        let page = doc.pages().get(page_index as _).context("page out of range")?;
        let mut objects = Vec::new();
        for (index, object) in page.objects().iter().enumerate() {
            let rect = Rect::from_pdf(&object.bounds()?.to_rect());
            if let Some(t) = object.as_text_object() {
                let text = t.text();
                if text.trim().is_empty() {
                    continue;
                }
                let color = object.fill_color().ok().map(|c| [c.red(), c.green(), c.blue()]);
                objects.push(PageObject { index, kind: "text", rect, text: Some(text), font_size: Some(t.scaled_font_size().value), color });
            } else if object.as_image_object().is_some() {
                objects.push(PageObject { index, kind: "image", rect, text: None, font_size: None, color: None });
            }
        }

        let mut fields = Vec::new();
        let mut states: Option<Vec<Option<bool>>> = None;
        for (annotation, a) in page.annotations().iter().enumerate() {
            let Some(field) = a.as_form_field() else { continue };
            let rect = Rect::from_pdf(&a.bounds()?);
            let name = field.name().unwrap_or_default();
            let (kind, value, checked, options) = match field {
                PdfFormField::Text(f) => ("text", f.value(), None, vec![]),
                PdfFormField::Checkbox(f) => ("checkbox", None, f.is_checked().ok(), vec![]),
                PdfFormField::RadioButton(f) => ("radio", None, f.is_checked().ok(), vec![]),
                PdfFormField::ComboBox(f) => ("combo", f.value(), None, f.options().iter().filter_map(|o| o.label().cloned()).collect()),
                PdfFormField::ListBox(f) => ("list", f.value(), None, f.options().iter().filter_map(|o| o.label().cloned()).collect()),
                _ => continue, // push buttons, signatures, unknown
            };
            let checked = if checked.is_some() {
                let states = states.get_or_insert_with(|| std::fs::read(path).map(|pdf| crate::annots::checked_states(&pdf, page_index)).unwrap_or_default());
                states.get(annotation).copied().flatten().or(checked)
            } else {
                checked
            };
            fields.push(FormField { annotation, kind, name, rect, value, checked, options });
        }

        let segments = page
            .text()?
            .segments()
            .iter()
            .filter(|s| !s.text().trim().is_empty())
            .map(|s| TextSegment { rect: Rect::from_pdf(&s.bounds()), text: s.text() })
            .collect();
        Ok(PageObjects { objects, fields, segments })
    }

    /// Applies `req` to the PDF at `path` and returns the new file.
    pub fn edit(&self, path: &Path, req: &EditRequest) -> Result<Vec<u8>> {
        let mut pdf = self.load(path)?.save_to_bytes()?;
        let content: Vec<&EditOp> = req.ops.iter().filter(|o| !o.is_annotation() && !matches!(o, EditOp::Flatten)).collect();
        let redactions: Vec<(u16, Rect)> = req.ops.iter().filter_map(|o| match o { EditOp::Redact { page, rect } => Some((*page, *rect)), _ => None }).collect();
        if !content.is_empty() {
            pdf = self.apply_content(&pdf, &content)?;
        }
        let annots: Vec<&EditOp> = req.ops.iter().filter(|o| o.is_annotation()).collect();
        if !annots.is_empty() || !redactions.is_empty() {
            pdf = crate::annots::apply(&pdf, &annots, &redactions)?;
        }
        if req.ops.iter().any(|o| matches!(o, EditOp::Flatten)) {
            pdf = crate::annots::flatten(&pdf)?;
        }
        if let Some(level) = req.compress {
            pdf = crate::secure::compress(&pdf, level)?;
        }
        if let Some(p) = &req.protect {
            pdf = crate::secure::protect(&pdf, p)?;
        }
        Ok(pdf)
    }

    fn apply_content(&self, pdf: &[u8], ops: &[&EditOp]) -> Result<Vec<u8>> {
        let mut doc = self.load_bytes(pdf)?;
        let fonts = Fonts::new(&mut doc);
        let count = doc.pages().len();
        let mut pages: Vec<u16> = ops.iter().filter_map(|o| o.page()).collect();
        pages.sort_unstable();
        pages.dedup();
        for p in pages {
            anyhow::ensure!(p < count as u16, "page {} out of range", p + 1);
            let page_ops: Vec<&EditOp> = ops.iter().copied().filter(|o| o.page() == Some(p)).collect();
            let mut page = doc.pages().get(p as _)?;
            page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
            apply_page(&doc, &fonts, &mut page, &page_ops).with_context(|| format!("page {}", p + 1))?;
            page.regenerate_content()?;
        }
        for op in ops {
            if let EditOp::Stamp(spec) = op {
                stamp(&doc, &fonts, spec)?;
            }
        }
        Ok(doc.save_to_bytes()?)
    }
}

fn object_index(op: &EditOp) -> Option<usize> {
    match op {
        EditOp::EditText { object, .. } | EditOp::MoveObject { object, .. } | EditOp::DeleteObject { object, .. } | EditOp::ReplaceImage { object, .. } => Some(*object),
        _ => None,
    }
}

fn apply_page<'a>(doc: &PdfDocument<'a>, fonts: &Fonts, page: &mut PdfPage<'a>, ops: &[&EditOp]) -> Result<()> {
    // 1. Ops on existing objects, highest index first so removals don't shift the rest.
    let mut indexed: Vec<&EditOp> = ops.iter().copied().filter(|o| object_index(o).is_some()).collect();
    // Same object: move/replace first, so an edit_text replacement inherits the new transform.
    let rank = |o: &EditOp| match o {
        EditOp::MoveObject { .. } | EditOp::ReplaceImage { .. } => 0,
        EditOp::EditText { .. } => 1,
        _ => 2,
    };
    indexed.sort_by_key(|o| (std::cmp::Reverse(object_index(o)), rank(o)));
    for op in indexed {
        match op {
            EditOp::EditText { object, text, .. } => edit_text(doc, fonts, page, *object, text)?,
            EditOp::MoveObject { object, rect, rotation, .. } => {
                let mut obj = page.objects().get(*object as _).context("object not found")?;
                let b = obj.bounds()?.to_rect();
                let (bw, bh) = (b.width().value.max(0.01), b.height().value.max(0.01));
                let (sx, sy) = (rect.w / bw, rect.h / bh);
                obj.transform(sx, 0.0, 0.0, sy, rect.x - sx * b.left().value, rect.y - sy * b.bottom().value)?;
                if *rotation != 0.0 {
                    // Clockwise about the new centre.
                    let (s, c) = rotation.to_radians().sin_cos();
                    let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
                    obj.transform(c, -s, s, c, cx - cx * c - cy * s, cy + cx * s - cy * c)?;
                }
            }
            EditOp::DeleteObject { object, .. } => {
                remove_object(page, *object)?;
            }
            EditOp::ReplaceImage { object, data, .. } => {
                let mut obj = page.objects().get(*object as _).context("object not found")?;
                obj.as_image_object_mut().context("object is not an image")?.set_image(&decode_image(data)?)?;
            }
            _ => unreachable!(),
        }
    }

    // 2. Redactions, before new content so nothing added here gets removed.
    let rects: Vec<Rect> = ops.iter().filter_map(|o| match o { EditOp::Redact { rect, .. } => Some(*rect), _ => None }).collect();
    if !rects.is_empty() {
        redact(doc, fonts, page, &rects)?;
    }

    // 3. New content, in request order (later ops draw on top).
    for op in ops {
        match op {
            EditOp::Ink { strokes, color: c, width, opacity, .. } => {
                for stroke in strokes.iter().filter(|s| !s.is_empty()) {
                    let [x0, y0] = stroke[0];
                    let mut path = PdfPagePathObject::new(doc, PdfPoints::new(x0), PdfPoints::new(y0), Some(color(*c, *opacity)), Some(PdfPoints::new(*width)), None)?;
                    // A single click still draws a dot.
                    let rest = if stroke.len() == 1 { &stroke[..] } else { &stroke[1..] };
                    for [x, y] in rest {
                        path.line_to(PdfPoints::new(*x + if stroke.len() == 1 { 0.01 } else { 0.0 }), PdfPoints::new(*y))?;
                    }
                    path.set_line_cap(PdfPageObjectLineCap::Round)?;
                    path.set_line_join(PdfPageObjectLineJoin::Round)?;
                    page.objects_mut().add_path_object(path)?;
                }
            }
            EditOp::Shape { kind, rect, stroke, fill, width, .. } => {
                let (s, w, f) = (Some(color(*stroke, 1.0)), Some(PdfPoints::new(*width)), fill.map(|f| color(f, 1.0)));
                match kind {
                    ShapeKind::Rect => {
                        page.objects_mut().create_path_object_rect(normalised(rect).pdf(), s, w, f)?;
                    }
                    ShapeKind::Ellipse => {
                        page.objects_mut().create_path_object_ellipse(normalised(rect).pdf(), s, w, f)?;
                    }
                    ShapeKind::Line | ShapeKind::Arrow => {
                        let (x1, y1, x2, y2) = (rect.x, rect.y, rect.x + rect.w, rect.y + rect.h);
                        let mut path = PdfPagePathObject::new(doc, PdfPoints::new(x1), PdfPoints::new(y1), s, w, None)?;
                        path.line_to(PdfPoints::new(x2), PdfPoints::new(y2))?;
                        if *kind == ShapeKind::Arrow {
                            let angle = (y2 - y1).atan2(x2 - x1);
                            let head = (width * 4.0).max(8.0);
                            for side in [-0.5f32, 0.5] {
                                let a = angle + std::f32::consts::PI + side;
                                path.move_to(PdfPoints::new(x2), PdfPoints::new(y2))?;
                                path.line_to(PdfPoints::new(x2 + head * a.cos()), PdfPoints::new(y2 + head * a.sin()))?;
                            }
                        }
                        path.set_line_cap(PdfPageObjectLineCap::Round)?;
                        page.objects_mut().add_path_object(path)?;
                    }
                }
            }
            EditOp::Text { x, y, text, size, color: c, font, bold, .. } => {
                let token = fonts.pick(*font, *bold);
                for (i, line) in text.lines().enumerate().filter(|(_, l)| !l.is_empty()) {
                    // (x, y) is the box's top-left; first baseline sits one ascent (~0.8em) below.
                    let baseline = y - size * 0.8 - i as f32 * size * 1.2;
                    let mut obj = page.objects_mut().create_text_object(PdfPoints::new(*x), PdfPoints::new(baseline), line, token, PdfPoints::new(*size))?;
                    obj.set_fill_color(color(*c, 1.0))?;
                }
            }
            EditOp::Image { rect, data, .. } => {
                let img = decode_image(data)?;
                let mut obj = PdfPageImageObject::new_with_size(doc, &img, PdfPoints::new(rect.w), PdfPoints::new(rect.h))?;
                obj.translate(PdfPoints::new(rect.x), PdfPoints::new(rect.y))?;
                page.objects_mut().add_image_object(obj)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// shortcut: pdfium-render 0.8.37 destroys a removed object twice (enum and variant both
/// implement Drop), so the handle is leaked instead; drop this once the crate fixes it.
fn remove_object(page: &mut PdfPage, index: usize) -> Result<()> {
    std::mem::forget(page.objects_mut().remove_object_at_index(index as _)?);
    Ok(())
}

fn normalised(r: &Rect) -> Rect {
    Rect { x: r.x.min(r.x + r.w), y: r.y.min(r.y + r.h), w: r.w.abs(), h: r.h.abs() }
}

fn edit_text<'a>(doc: &PdfDocument<'a>, fonts: &Fonts, page: &mut PdfPage<'a>, index: usize, text: &str) -> Result<()> {
    let text = text.replace('\n', " ");
    if text.trim().is_empty() {
        // PDFium crashes on empty text objects; an emptied text is a deletion.
        remove_object(page, index)?;
        return Ok(());
    }
    let mut obj = page.objects().get(index as _).context("object not found")?;
    let t = obj.as_text_object().context("object is not text")?;
    let font = t.font().name();
    if !font.contains('+') {
        // Fully embedded or standard font: keep it.
        obj.as_text_object_mut().unwrap().set_text(&text)?;
        return Ok(());
    }
    // Subset fonts only carry the glyphs already used, so re-set the text in the closest standard font.
    let (size, mode) = (t.unscaled_font_size(), t.render_mode());
    let fill = obj.fill_color().unwrap_or(PdfColor::BLACK);
    let mut replacement = PdfPageObject::from(PdfPageTextObject::new(doc, &text, fonts.like(&font), size)?);
    replacement.transform_from(&obj)?;
    replacement.set_fill_color(fill)?;
    if let Some(t) = replacement.as_text_object_mut() {
        t.set_render_mode(mode)?;
    }
    remove_object(page, index)?;
    page.objects_mut().add_object(replacement)?;
    Ok(())
}

/// Removes everything under `rects` from the page content, then paints black boxes.
fn redact<'a>(doc: &PdfDocument<'a>, fonts: &Fonts, page: &mut PdfPage<'a>, rects: &[Rect]) -> Result<()> {
    let hits = |r: &Rect| rects.iter().any(|x| x.intersects(r));
    let covered = |r: &Rect| rects.iter().any(|x| x.contains(r));
    let mut plans: Vec<(usize, Plan)> = Vec::new();
    let mut rasterize = false;
    {
        let text = page.text()?;
        for (i, obj) in page.objects().iter().enumerate() {
            let b = Rect::from_pdf(&obj.bounds()?.to_rect());
            if !hits(&b) {
                continue;
            }
            if covered(&b) {
                plans.push((i, Plan::Remove));
                continue;
            }
            match obj.object_type() {
                PdfPageObjectType::Text => {
                    let t = obj.as_text_object().unwrap();
                    let mut runs: Vec<Survivor> = Vec::new();
                    let mut open = false;
                    for c in text.chars_for_object(t)?.iter() {
                        let cb = c.loose_bounds()?;
                        let (cx, cy) = ((cb.left().value + cb.right().value) / 2.0, (cb.bottom().value + cb.top().value) / 2.0);
                        if rects.iter().any(|r| r.contains_point(cx, cy)) {
                            open = false;
                            continue;
                        }
                        let ch = c.unicode_string().unwrap_or_default();
                        if open {
                            runs.last_mut().unwrap().text.push_str(&ch);
                        } else {
                            let (ox, oy) = c.origin()?;
                            runs.push(Survivor { text: ch, x: ox.value, y: oy.value, size: c.scaled_font_size().value });
                            open = true;
                        }
                    }
                    let color = obj.fill_color().unwrap_or(PdfColor::BLACK);
                    let invisible = t.render_mode() == PdfPageTextRenderMode::Invisible;
                    plans.push((i, Plan::Rewrite { runs, font: t.font().name(), color, invisible }));
                }
                PdfPageObjectType::Image => plans.push((i, Plan::Blacken(rects.iter().filter(|r| r.intersects(&b)).copied().collect()))),
                // Nested content we can't cut precisely: fall back to rasterising the page.
                PdfPageObjectType::XObjectForm => rasterize = true,
                // shortcut: vector paths only partly under a box stay in the file (hidden); cut them with path clipping if that matters.
                _ => {}
            }
        }
    }
    if rasterize {
        return rasterize_page(doc, page, rects);
    }
    plans.sort_by_key(|(i, _)| std::cmp::Reverse(*i));
    for (i, plan) in plans {
        match plan {
            Plan::Remove => {
                remove_object(page, i)?;
            }
            Plan::Rewrite { runs, font, color, invisible } => {
                remove_object(page, i)?;
                for run in runs.iter().filter(|r| !r.text.trim().is_empty()) {
                    let mut obj = page.objects_mut().create_text_object(PdfPoints::new(run.x), PdfPoints::new(run.y), &run.text, fonts.like(&font), PdfPoints::new(run.size))?;
                    obj.set_fill_color(color)?;
                    if invisible {
                        obj.as_text_object_mut().unwrap().set_render_mode(PdfPageTextRenderMode::Invisible)?;
                    }
                }
            }
            Plan::Blacken(hit) => {
                let mut obj = page.objects().get(i as _)?;
                let b = Rect::from_pdf(&obj.bounds()?.to_rect());
                let image = obj.as_image_object_mut().unwrap();
                let Ok(raw) = image.get_raw_image() else { return rasterize_page(doc, page, rects) };
                let mut rgba = raw.to_rgba8();
                let (w, h) = (rgba.width() as f32, rgba.height() as f32);
                for r in hit {
                    let x0 = (((r.x - b.x) / b.w) * w).floor().clamp(0.0, w) as u32;
                    let x1 = (((r.x + r.w - b.x) / b.w) * w).ceil().clamp(0.0, w) as u32;
                    let y0 = (((b.y + b.h - (r.y + r.h)) / b.h) * h).floor().clamp(0.0, h) as u32;
                    let y1 = (((b.y + b.h - r.y) / b.h) * h).ceil().clamp(0.0, h) as u32;
                    for y in y0..y1 {
                        for x in x0..x1 {
                            rgba.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
                        }
                    }
                }
                image.set_image(&image::DynamicImage::ImageRgba8(rgba))?;
            }
        }
    }
    for r in rects {
        page.objects_mut().create_path_object_rect(r.pdf(), None, None, Some(PdfColor::BLACK))?;
    }
    Ok(())
}

/// Last resort for content that can't be cut object by object: the page becomes one image
/// (with the black boxes burned in), so nothing under them survives.
fn rasterize_page<'a>(doc: &PdfDocument<'a>, page: &mut PdfPage<'a>, rects: &[Rect]) -> Result<()> {
    for r in rects {
        page.objects_mut().create_path_object_rect(r.pdf(), None, None, Some(PdfColor::BLACK))?;
    }
    page.regenerate_content()?;
    let (w, h) = (page.width().value, page.height().value);
    let cfg = PdfRenderConfig::new().set_target_width((w / 72.0 * 200.0) as _).render_annotations(false).render_form_data(false);
    let img = {
        let bitmap = page.render_with_config(&cfg)?;
        image::RgbaImage::from_raw(bitmap.width() as u32, bitmap.height() as u32, bitmap.as_rgba_bytes()).context("bitmap")?
    };
    while page.objects().len() > 0 {
        remove_object(page, 0)?;
    }
    let mut obj = PdfPageImageObject::new_with_size(doc, &image::DynamicImage::ImageRgba8(img), PdfPoints::new(w), PdfPoints::new(h))?;
    obj.translate(PdfPoints::new(0.0), PdfPoints::new(0.0))?;
    page.objects_mut().add_image_object(obj)?;
    Ok(())
}

fn stamp<'a>(doc: &PdfDocument<'a>, fonts: &Fonts, spec: &StampSpec) -> Result<()> {
    let count = doc.pages().len() as usize;
    let pages: Vec<usize> = match spec.pages.as_deref().map(str::trim) {
        Some(r) if !r.is_empty() => parse_ranges(r, count)?.concat(),
        _ => (0..count).collect(),
    };
    let image = match &spec.image {
        Some(data) => {
            // Opacity is baked into the alpha channel.
            let mut rgba = decode_image(data)?.to_rgba8();
            for p in rgba.pixels_mut() {
                p.0[3] = (p.0[3] as f32 * spec.opacity.clamp(0.0, 1.0)) as u8;
            }
            Some(image::DynamicImage::ImageRgba8(rgba))
        }
        None => {
            anyhow::ensure!(!spec.text.trim().is_empty(), "stamp needs text or an image");
            None
        }
    };
    let date = chrono::Local::now().format("%d-%m-%Y").to_string();
    for (n, &i) in pages.iter().enumerate() {
        let mut page = doc.pages().get(i as _)?;
        let (w, h) = (page.width().value, page.height().value);
        let object = match &image {
            Some(img) => {
                let ow = spec.size;
                PdfPageObject::from(PdfPageImageObject::new_with_size(doc, img, PdfPoints::new(ow), PdfPoints::new(ow * img.height() as f32 / img.width() as f32))?)
            }
            None => {
                let text = spec
                    .text
                    .replace("{page}", &(i + 1).to_string())
                    .replace("{pages}", &count.to_string())
                    .replace("{date}", &date)
                    .replace("{bates}", &format!("{:0width$}", spec.bates_start as usize + n, width = spec.bates_digits));
                let mut t = PdfPageObject::from(PdfPageTextObject::new(doc, text, fonts.helvetica_bold, PdfPoints::new(spec.size))?);
                t.set_fill_color(color(spec.color, spec.opacity))?;
                t
            }
        };
        let mut obj = page.objects_mut().add_object(object)?;
        let b = obj.bounds()?.to_rect();
        let (ow, oh) = (b.width().value, b.height().value);
        let m = spec.margin;
        let tx = match spec.anchor {
            Anchor::TopLeft | Anchor::BottomLeft => m + ow / 2.0,
            Anchor::TopRight | Anchor::BottomRight => w - m - ow / 2.0,
            _ => w / 2.0,
        };
        let ty = match spec.anchor {
            Anchor::TopLeft | Anchor::TopCenter | Anchor::TopRight => h - m - oh / 2.0,
            Anchor::Center => h / 2.0,
            _ => m + oh / 2.0,
        };
        obj.translate(PdfPoints::new(-(b.left().value + ow / 2.0)), PdfPoints::new(-(b.bottom().value + oh / 2.0)))?;
        if spec.rotation != 0.0 {
            obj.rotate_counter_clockwise_degrees(spec.rotation)?;
        }
        obj.translate(PdfPoints::new(tx), PdfPoints::new(ty))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{shared, text_pdf};

    fn page_text(engine: &Engine, pdf: &[u8]) -> String {
        let doc = engine.load_bytes(pdf).unwrap();
        let page = doc.pages().get(0).unwrap();
        let text = page.text().unwrap().all();
        text
    }

    fn png(w: u32, h: u32) -> String {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 7 % 256) as u8, (y * 13 % 256) as u8, ((x ^ y) % 256) as u8]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        base64::engine::general_purpose::STANDARD.encode(out)
    }

    fn save(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("core-engine-{name}.pdf"));
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn redaction_removes_text() {
        let engine = shared();
        let engine = engine.lock().unwrap();
        let src = text_pdf(&engine, "redact", &[(72.0, 700.0, 14.0, "TOPSECRET line"), (72.0, 600.0, 14.0, "Name: John Doe"), (72.0, 500.0, 14.0, "Keep this")]);
        let objs = engine.page_objects(&src.path, 0).unwrap();
        let name = objs.objects.iter().find(|o| o.text.as_deref() == Some("Name: John Doe")).unwrap();
        // Whole first line, and only the right half of the second ("John Doe").
        let half = Rect { x: name.rect.x + name.rect.w * 0.45, y: name.rect.y - 2.0, w: name.rect.w, h: name.rect.h + 4.0 };
        let req = EditRequest { ops: vec![EditOp::Redact { page: 0, rect: Rect { x: 60.0, y: 690.0, w: 300.0, h: 30.0 } }, EditOp::Redact { page: 0, rect: half }], ..Default::default() };
        let out = engine.edit(&src.path, &req).unwrap();
        let text = page_text(&engine, &out);
        assert!(!text.contains("TOPSECRET") && !text.contains("John") && !text.contains("Doe"), "{text}");
        assert!(text.contains("Name") && text.contains("Keep this"), "{text}");
        // And not just hidden: the raw bytes don't carry it either.
        let raw = lopdf::Document::load_mem(&out).unwrap();
        let mut all = Vec::new();
        for p in raw.get_pages().values() {
            all.extend(raw.get_page_content(*p));
        }
        assert!(!String::from_utf8_lossy(&all).contains("SECRET"));
    }

    #[test]
    fn annotations_content_and_stamps() {
        let engine = shared();
        let engine = engine.lock().unwrap();
        let src = text_pdf(&engine, "annot", &[(72.0, 700.0, 14.0, "Hello world"), (72.0, 600.0, 14.0, "Old text")]);
        let old = engine.page_objects(&src.path, 0).unwrap().objects.iter().find(|o| o.text.as_deref() == Some("Old text")).unwrap().index;
        let r = Rect { x: 72.0, y: 697.0, w: 80.0, h: 16.0 };
        let ops = vec![
            EditOp::Markup { page: 0, kind: MarkupKind::Highlight, rects: vec![r], color: [255, 230, 0] },
            EditOp::Markup { page: 0, kind: MarkupKind::Squiggly, rects: vec![r], color: [255, 0, 0] },
            EditOp::Note { page: 0, x: 400.0, y: 700.0, text: "Catatan".into(), color: [255, 200, 0] },
            EditOp::Link { page: 0, rect: r, url: Some("https://example.com".into()), target_page: None },
            EditOp::Ink { page: 0, strokes: vec![vec![[100.0, 100.0], [150.0, 140.0], [200.0, 100.0]]], color: [0, 0, 255], width: 2.0, opacity: 1.0 },
            EditOp::Shape { page: 0, kind: ShapeKind::Arrow, rect: Rect { x: 300.0, y: 300.0, w: 100.0, h: 50.0 }, stroke: [255, 0, 0], fill: None, width: 2.0 },
            EditOp::Text { page: 0, x: 72.0, y: 400.0, text: "Kotak teks\nbaris dua".into(), size: 12.0, color: [0, 0, 0], font: StdFont::Times, bold: false },
            EditOp::Image { page: 0, rect: Rect { x: 300.0, y: 150.0, w: 100.0, h: 50.0 }, data: png(40, 20) },
            EditOp::EditText { page: 0, object: old, text: "New text".into() },
            EditOp::Stamp(StampSpec { text: "CONFIDENTIAL".into(), rotation: 45.0, ..Default::default() }),
            EditOp::Stamp(StampSpec { text: "DOC-{bates}".into(), anchor: Anchor::BottomRight, size: 9.0, opacity: 1.0, ..Default::default() }),
        ];
        let out = engine.edit(&src.path, &EditRequest { ops, ..Default::default() }).unwrap();
        let text = page_text(&engine, &out);
        for want in ["Hello world", "New text", "Kotak teks", "baris dua", "CONFIDENTIAL", "DOC-000001"] {
            assert!(text.contains(want), "missing {want:?} in {text}");
        }
        assert!(!text.contains("Old text"));
        let doc = engine.load_bytes(&out).unwrap();
        assert_eq!(doc.pages().get(0).unwrap().annotations().len(), 4);

        // Flatten bakes them into the content.
        let path = save("annot-out", &out);
        let flat = engine.edit(&path, &EditRequest { ops: vec![EditOp::Flatten], ..Default::default() }).unwrap();
        // Link stays; highlight, squiggly and note are baked in, page text untouched.
        assert_eq!(engine.load_bytes(&flat).unwrap().pages().get(0).unwrap().annotations().len(), 1);
        assert!(page_text(&engine, &flat).contains("Hello world"));
    }

    #[test]
    fn forms_fill_with_appearances() {
        use lopdf::{dictionary, Document, Object, Stream};
        let engine = shared();
        let engine = engine.lock().unwrap();
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let on = doc.add_object(Stream::new(dictionary! {"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),12.into(),12.into()]}, b"0 g 2 2 8 8 re f".to_vec()));
        let off = doc.add_object(Stream::new(dictionary! {"Type"=>"XObject","Subtype"=>"Form","BBox"=>vec![0.into(),0.into(),12.into(),12.into()]}, vec![]));
        let name = doc.add_object(dictionary! {"Type"=>"Annot","Subtype"=>"Widget","FT"=>"Tx","T"=>Object::string_literal("name"),"Rect"=>vec![100.into(),700.into(),300.into(),720.into()],"DA"=>Object::string_literal("/Helv 0 Tf 0 g")});
        let agree = doc.add_object(dictionary! {"Type"=>"Annot","Subtype"=>"Widget","FT"=>"Btn","T"=>Object::string_literal("agree"),"Rect"=>vec![100.into(),650.into(),112.into(),662.into()],"AS"=>"Off","AP"=>dictionary!{"N"=>dictionary!{"Ja"=>on,"Off"=>off}}});
        let page = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>pages_id,"MediaBox"=>vec![0.into(),0.into(),595.into(),842.into()],"Annots"=>vec![name.into(),agree.into()]});
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>vec![page.into()],"Count"=>1}));
        let form = dictionary! {"Fields"=>vec![name.into(),agree.into()],"DA"=>Object::string_literal("/Helv 0 Tf 0 g")};
        let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages_id,"AcroForm"=>form});
        doc.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let path = save("form", &bytes);

        let fields = engine.page_objects(&path, 0).unwrap().fields;
        assert_eq!(fields.iter().map(|f| f.kind).collect::<Vec<_>>(), ["text", "checkbox"]);
        let ops = vec![
            EditOp::Field { page: 0, annotation: fields[0].annotation, value: FieldValue::Text("Budi (Santoso)".into()) },
            EditOp::Field { page: 0, annotation: fields[1].annotation, value: FieldValue::Bool(true) },
        ];
        let out = engine.edit(&path, &EditRequest { ops, ..Default::default() }).unwrap();
        let filled = engine.page_objects(&save("form-out", &out), 0).unwrap().fields;
        assert_eq!(filled[0].value.as_deref(), Some("Budi (Santoso)"));
        assert_eq!(filled[1].checked, Some(true));
        // The appearance stream carries the value, so flattening keeps it visible.
        let flat = engine.edit(&save("form-out2", &out), &EditRequest { ops: vec![EditOp::Flatten], ..Default::default() }).unwrap();
        save("form-flat", &flat);
        assert!(page_text(&engine, &flat).contains("Budi (Santoso)"));
    }

    #[test]
    fn protect_unlock_compress() {
        let engine = shared();
        let engine = engine.lock().unwrap();
        let src = text_pdf(&engine, "secure", &[(72.0, 700.0, 14.0, "Rahasia")]);
        let big = EditRequest { ops: vec![EditOp::Image { page: 0, rect: Rect { x: 0.0, y: 0.0, w: 595.0, h: 400.0 }, data: png(2400, 1600) }], ..Default::default() };
        let with_image = engine.edit(&src.path, &big).unwrap();
        let small = crate::secure::compress(&with_image, CompressLevel::High).unwrap();
        assert!(small.len() * 2 < with_image.len(), "{} -> {}", with_image.len(), small.len());
        assert!(page_text(&engine, &small).contains("Rahasia"));

        let req = EditRequest { protect: Some(Protect { user_password: "buka123".into(), owner_password: String::new(), allow_print: true, allow_copy: false, allow_edit: false }), ..Default::default() };
        let locked = engine.edit(&src.path, &req).unwrap();
        assert!(engine.load_bytes(&locked).is_err(), "opened without password");
        let opened = engine.pdfium.load_pdf_from_byte_slice(&locked, Some("buka123")).unwrap();
        assert!(opened.pages().get(0).unwrap().text().unwrap().all().contains("Rahasia"));
        drop(opened);
        assert!(crate::secure::unlock(&locked, "salah").is_err());
        let plain = crate::secure::unlock(&locked, "buka123").unwrap();
        assert!(page_text(&engine, &plain).contains("Rahasia"));
    }
}
