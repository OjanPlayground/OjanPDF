//! Annotations and form values, written with lopdf together with their appearance streams
//! (PDFium's form API only sets /V, which would leave stale appearances behind).
use anyhow::{bail, Context, Result};
use lopdf::{dictionary, text_string, Dictionary, Document, Object, ObjectId, Stream};

use crate::edit::{EditOp, FieldValue, MarkupKind, Rect, Rgb};

fn rgb(c: Rgb) -> String {
    format!("{:.3} {:.3} {:.3}", c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0)
}

fn color_array(c: Rgb) -> Object {
    Object::Array(c.iter().map(|v| Object::Real(*v as f64 / 255.0)).collect())
}

fn rect_array(r: &Rect) -> Object {
    vec![r.x.into(), r.y.into(), (r.x + r.w).into(), (r.y + r.h).into()].into()
}

fn rect_of(dict: &Dictionary) -> Option<Rect> {
    let a = dict.get(b"Rect").ok()?.as_array().ok()?;
    let n: Vec<f32> = a.iter().filter_map(|o| o.as_float().ok()).collect();
    (n.len() == 4).then(|| Rect { x: n[0].min(n[2]), y: n[1].min(n[3]), w: (n[2] - n[0]).abs(), h: (n[3] - n[1]).abs() })
}

/// Form XObject used as an annotation's normal appearance.
fn appearance(doc: &mut Document, bbox: &Rect, resources: Dictionary, content: String) -> ObjectId {
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "BBox" => rect_array(bbox),
        "Resources" => resources,
    };
    doc.add_object(Stream::new(dict, content.into_bytes()))
}

fn annots_of(doc: &Document, page: ObjectId) -> Result<Vec<ObjectId>> {
    let dict = doc.get_dictionary(page)?;
    let Ok(annots) = dict.get(b"Annots") else { return Ok(vec![]) };
    let (_, annots) = doc.dereference(annots)?;
    Ok(annots.as_array()?.iter().filter_map(|o| o.as_reference().ok()).collect())
}

fn set_annots(doc: &mut Document, page: ObjectId, ids: Vec<ObjectId>) -> Result<()> {
    let array: Vec<Object> = ids.into_iter().map(Object::Reference).collect();
    doc.get_dictionary_mut(page)?.set("Annots", array);
    Ok(())
}

fn push_annot(doc: &mut Document, page: ObjectId, mut annot: Dictionary) -> Result<()> {
    annot.set("Type", "Annot");
    annot.set("P", page);
    annot.set("F", 4); // print
    let id = doc.add_object(annot);
    let mut ids = annots_of(doc, page)?;
    ids.push(id);
    set_annots(doc, page, ids)
}

/// Looks `key` up on the field or its ancestors (field attributes are inheritable).
fn inherited<'a>(doc: &'a Document, mut id: ObjectId, key: &[u8]) -> Option<&'a Object> {
    for _ in 0..32 {
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(v) = dict.get(key) {
            return Some(v);
        }
        id = dict.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

/// The field that owns `widget`'s value: itself if it has a name, else its parent.
fn terminal_field(doc: &Document, widget: ObjectId) -> ObjectId {
    let dict = doc.get_dictionary(widget).ok();
    match dict {
        Some(d) if d.has(b"T") => widget,
        Some(d) => d.get(b"Parent").and_then(Object::as_reference).unwrap_or(widget),
        None => widget,
    }
}

/// PDF literal string in WinAnsi (Helvetica's encoding); unsupported characters become '?'.
fn pdf_string(s: &str) -> Vec<u8> {
    let mut out = vec![b'('];
    for c in s.chars() {
        let b = if (c as u32) < 256 { c as u8 } else { b'?' };
        if matches!(b, b'(' | b')' | b'\\') {
            out.push(b'\\');
        }
        out.push(b);
    }
    out.push(b')');
    out
}

fn helvetica() -> Dictionary {
    dictionary! { "Font" => dictionary! { "Helv" => dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    }}}
}

fn set_field(doc: &mut Document, page: ObjectId, index: usize, value: &FieldValue) -> Result<()> {
    let widget = *annots_of(doc, page)?.get(index).context("form field not found")?;
    let field = terminal_field(doc, widget);
    let kind = inherited(doc, widget, b"FT").and_then(|o| o.as_name().ok()).map(<[u8]>::to_vec).context("not a form field")?;
    let flags = inherited(doc, widget, b"Ff").and_then(|o| o.as_i64().ok()).unwrap_or(0);
    match (kind.as_slice(), value) {
        (b"Tx" | b"Ch", FieldValue::Text(text)) => {
            doc.get_dictionary_mut(field)?.set("V", text_string(text));
            let rect = rect_of(doc.get_dictionary(widget)?).context("field has no rectangle")?;
            let da = inherited(doc, widget, b"DA").and_then(|o| o.as_str().ok()).map(|b| String::from_utf8_lossy(b).into_owned());
            // Font size from /DA ("/Helv 10 Tf"); 0 means auto.
            let da_size = da.as_deref().and_then(|da| {
                let tokens: Vec<&str> = da.split_whitespace().collect();
                tokens.iter().position(|t| *t == "Tf").and_then(|i| tokens.get(i.wrapping_sub(1))).and_then(|s| s.parse::<f32>().ok())
            });
            let size = da_size.filter(|s| *s > 0.0).unwrap_or((rect.h * 0.65).min(12.0)).max(4.0);
            let multiline = flags & (1 << 12) != 0;
            let lines: Vec<&str> = if multiline { text.lines().collect() } else { vec![text.lines().next().unwrap_or("")] };
            let first = if multiline { rect.h - 2.0 - size } else { (rect.h - size) / 2.0 + size * 0.22 };
            let mut body = Vec::new();
            for (i, line) in lines.iter().enumerate() {
                if i > 0 {
                    body.extend_from_slice(format!("0 {:.2} Td ", -size * 1.15).as_bytes());
                }
                body.extend(pdf_string(line));
                body.extend_from_slice(b" Tj ");
            }
            let mut content = format!("/Tx BMC q 1 1 {:.2} {:.2} re W n BT /Helv {size:.2} Tf 0 g 2 {first:.2} Td ", rect.w - 2.0, rect.h - 2.0).into_bytes();
            content.extend(body);
            content.extend_from_slice(b"ET Q EMC");
            let bbox = Rect { x: 0.0, y: 0.0, w: rect.w, h: rect.h };
            let ap = appearance(doc, &bbox, helvetica(), String::new());
            if let Ok(Object::Stream(s)) = doc.get_object_mut(ap) {
                s.set_content(content);
            }
            doc.get_dictionary_mut(widget)?.set("AP", dictionary! { "N" => ap });
        }
        (b"Btn", FieldValue::Bool(on)) => {
            // The "on" appearance state is whatever name besides /Off the widget defines.
            let on_name = doc
                .get_dictionary(widget)?
                .get(b"AP")
                .and_then(|ap| doc.dereference(ap))
                .and_then(|(_, ap)| ap.as_dict())
                .and_then(|ap| ap.get(b"N"))
                .and_then(|n| doc.dereference(n))
                .and_then(|(_, n)| n.as_dict())
                .ok()
                .and_then(|n| n.iter().map(|(k, _)| k.clone()).find(|k| k != b"Off"))
                .unwrap_or_else(|| b"Yes".to_vec());
            let radio = flags & (1 << 15) != 0;
            if radio {
                if !on {
                    return Ok(());
                }
                let kids: Vec<ObjectId> = doc
                    .get_dictionary(field)?
                    .get(b"Kids")
                    .and_then(Object::as_array)
                    .map(|k| k.iter().filter_map(|o| o.as_reference().ok()).collect())
                    .unwrap_or_else(|_| vec![widget]);
                for kid in kids {
                    let state = if kid == widget { on_name.clone() } else { b"Off".to_vec() };
                    doc.get_dictionary_mut(kid)?.set("AS", Object::Name(state));
                }
                doc.get_dictionary_mut(field)?.set("V", Object::Name(on_name));
            } else {
                let state = if *on { on_name } else { b"Off".to_vec() };
                doc.get_dictionary_mut(widget)?.set("AS", Object::Name(state.clone()));
                doc.get_dictionary_mut(field)?.set("V", Object::Name(state));
            }
        }
        (k, v) => bail!("value {v:?} does not fit a /{} field", String::from_utf8_lossy(k)),
    }
    Ok(())
}

/// Drops annotations (and widgets with their values) touching a redaction box.
fn remove_annots_under(doc: &mut Document, page: ObjectId, rect: &Rect) -> Result<()> {
    let ids = annots_of(doc, page)?;
    let mut doomed: Vec<ObjectId> = Vec::new();
    for id in &ids {
        let Ok(dict) = doc.get_dictionary(*id) else { continue };
        if rect_of(dict).is_some_and(|r| r.intersects(rect)) {
            doomed.push(*id);
            if let Ok(popup) = dict.get(b"Popup").and_then(Object::as_reference) {
                doomed.push(popup);
            }
        }
    }
    if doomed.is_empty() {
        return Ok(());
    }
    set_annots(doc, page, ids.into_iter().filter(|id| !doomed.contains(id)).collect())?;
    let unlink = |arr: &mut Vec<Object>, id: ObjectId| arr.retain(|o| o.as_reference().ok() != Some(id));
    for id in doomed {
        let field = terminal_field(doc, id);
        if let Ok(f) = doc.get_dictionary_mut(field) {
            f.remove(b"V"); // the value must not survive in the field tree either
            if let Ok(Object::Array(kids)) = f.get_mut(b"Kids") {
                unlink(kids, id);
            }
        }
        if let Ok(form) = doc.catalog().and_then(|c| c.get(b"AcroForm")).and_then(Object::as_reference) {
            if let Ok(Object::Array(fields)) = doc.get_dictionary_mut(form).and_then(|f| f.get_mut(b"Fields")) {
                unlink(fields, id);
            }
        } else if let Ok(Object::Array(fields)) = doc.catalog_mut().and_then(|c| c.get_mut(b"AcroForm")).and_then(Object::as_dict_mut).and_then(|f| f.get_mut(b"Fields")) {
            unlink(fields, id);
        }
        doc.objects.remove(&id);
    }
    Ok(())
}

fn markup(doc: &mut Document, kind: MarkupKind, rects: &[Rect], c: Rgb) -> Result<Dictionary> {
    anyhow::ensure!(!rects.is_empty(), "markup needs at least one rectangle");
    let (x0, y0) = (rects.iter().map(|r| r.x).fold(f32::MAX, f32::min), rects.iter().map(|r| r.y).fold(f32::MAX, f32::min));
    let (x1, y1) = (rects.iter().map(|r| r.x + r.w).fold(f32::MIN, f32::max), rects.iter().map(|r| r.y + r.h).fold(f32::MIN, f32::max));
    let bbox = Rect { x: x0 - 1.0, y: y0 - 1.0, w: x1 - x0 + 2.0, h: y1 - y0 + 2.0 };
    let quads: Vec<Object> = rects.iter().flat_map(|r| [r.x, r.y + r.h, r.x + r.w, r.y + r.h, r.x, r.y, r.x + r.w, r.y]).map(Object::from).collect();
    let mut content = String::from("q ");
    let mut resources = Dictionary::new();
    let subtype = match kind {
        MarkupKind::Highlight => {
            resources.set("ExtGState", dictionary! { "GS0" => dictionary! { "Type" => "ExtGState", "BM" => "Multiply" } });
            content += &format!("/GS0 gs {} rg ", rgb(c));
            for r in rects {
                content += &format!("{:.2} {:.2} {:.2} {:.2} re ", r.x, r.y, r.w, r.h);
            }
            content += "f ";
            "Highlight"
        }
        MarkupKind::Underline | MarkupKind::Strikeout => {
            content += &format!("{} RG ", rgb(c));
            for r in rects {
                let lw = (r.h * 0.07).max(0.75);
                let y = if kind == MarkupKind::Underline { r.y + lw } else { r.y + r.h * 0.45 };
                content += &format!("{lw:.2} w {:.2} {y:.2} m {:.2} {y:.2} l S ", r.x, r.x + r.w);
            }
            if kind == MarkupKind::Underline { "Underline" } else { "StrikeOut" }
        }
        MarkupKind::Squiggly => {
            content += &format!("{} RG 0.75 w ", rgb(c));
            for r in rects {
                let step = (r.h * 0.12).max(1.5);
                let mut x = r.x;
                content += &format!("{:.2} {:.2} m ", x, r.y + step);
                let mut up = false;
                while x < r.x + r.w {
                    x = (x + step).min(r.x + r.w);
                    content += &format!("{x:.2} {:.2} l ", r.y + if up { step * 2.0 } else { 0.5 });
                    up = !up;
                }
                content += "S ";
            }
            "Squiggly"
        }
    };
    content += "Q";
    let ap = appearance(doc, &bbox, resources, content);
    Ok(dictionary! {
        "Subtype" => subtype,
        "Rect" => rect_array(&bbox),
        "QuadPoints" => quads,
        "C" => color_array(c),
        "T" => text_string("OjanPDF"),
        "AP" => dictionary! { "N" => ap },
    })
}

fn note(doc: &mut Document, x: f32, y: f32, text: &str, c: Rgb) -> Dictionary {
    let r = Rect { x, y: y - 20.0, w: 20.0, h: 20.0 };
    let content = format!(
        "q {} rg 0.35 G 0.75 w {:.2} {:.2} 18 18 re B 0.25 G 1 w {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} m {:.2} {:.2} l S Q",
        rgb(c), x + 1.0, y - 19.0,
        x + 5.0, y - 7.0, x + 15.0, y - 7.0,
        x + 5.0, y - 11.0, x + 15.0, y - 11.0,
        x + 5.0, y - 15.0, x + 12.0, y - 15.0,
    );
    let ap = appearance(doc, &r, Dictionary::new(), content);
    dictionary! {
        "Subtype" => "Text",
        "Rect" => rect_array(&r),
        "Contents" => text_string(text),
        "Name" => "Comment",
        "C" => color_array(c),
        "T" => text_string("OjanPDF"),
        "Open" => false,
        "AP" => dictionary! { "N" => ap },
    }
}

fn link(pages: &[ObjectId], rect: &Rect, url: Option<&str>, target: Option<u16>) -> Result<Dictionary> {
    let mut d = dictionary! { "Subtype" => "Link", "Rect" => rect_array(rect), "Border" => vec![0.into(), 0.into(), 0.into()] };
    match (url, target) {
        (Some(url), _) => {
            // Only safe schemes: a link must never run script.
            let lower = url.trim().to_lowercase();
            anyhow::ensure!(["http://", "https://", "mailto:", "tel:"].iter().any(|s| lower.starts_with(s)), "link must start with http(s)://, mailto: or tel:");
            d.set("A", dictionary! { "S" => "URI", "URI" => Object::string_literal(url.trim()) });
        }
        (None, Some(p)) => {
            let page = *pages.get(p as usize).context("link target page out of range")?;
            d.set("Dest", vec![page.into(), "Fit".into()]);
        }
        (None, None) => bail!("link needs a URL or a page"),
    }
    Ok(d)
}

pub(crate) fn apply(pdf: &[u8], ops: &[&EditOp], redactions: &[(u16, Rect)]) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(pdf)?;
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let page_id = |p: u16| pages.get(p as usize).copied().with_context(|| format!("page {} out of range", p + 1));

    // Field indices refer to the original /Annots order, so values go first.
    for op in ops {
        if let EditOp::Field { page, annotation, value } = op {
            set_field(&mut doc, page_id(*page)?, *annotation, value)?;
        }
    }
    for (page, rect) in redactions {
        remove_annots_under(&mut doc, page_id(*page)?, rect)?;
    }
    for op in ops {
        let (page, dict) = match op {
            EditOp::Markup { page, kind, rects, color } => (*page, markup(&mut doc, *kind, rects, *color)?),
            EditOp::Note { page, x, y, text, color } => (*page, note(&mut doc, *x, *y, text, *color)),
            EditOp::Link { page, rect, url, target_page } => (*page, link(&pages, rect, url.as_deref(), *target_page)?),
            _ => continue,
        };
        push_annot(&mut doc, page_id(page)?, dict)?;
    }
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

/// On/off state of each annotation on `page` (by /Annots index), from /AS. PDFium only reads
/// "Yes" as checked, but the on-state may have any name (e.g. /Ja, /1).
pub(crate) fn checked_states(pdf: &[u8], page: u16) -> Vec<Option<bool>> {
    let Ok(doc) = Document::load_mem(pdf) else { return vec![] };
    let Some(page) = doc.get_pages().into_values().nth(page as usize) else { return vec![] };
    annots_of(&doc, page)
        .unwrap_or_default()
        .into_iter()
        .map(|id| doc.get_dictionary(id).ok()?.get(b"AS").ok()?.as_name().ok().map(|n| n != b"Off"))
        .collect()
}

/// Draws every visible annotation's normal appearance into its page and removes the
/// annotations and the form. Links stay (they have no appearance, only behaviour).
/// Done here rather than with PDFium, whose flatten wrapper regenerates the page from stale
/// objects afterwards and loses what it just flattened.
pub fn flatten(pdf: &[u8]) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(pdf)?;
    let mut any = false;
    for page in doc.get_pages().into_values().collect::<Vec<_>>() {
        let mut keep = Vec::new();
        let mut draws = String::new();
        for id in annots_of(&doc, page)? {
            let Ok(dict) = doc.get_dictionary(id) else { continue };
            let subtype = dict.get(b"Subtype").and_then(Object::as_name).unwrap_or(b"");
            if subtype == b"Link" {
                keep.push(id);
                continue;
            }
            let flags = dict.get(b"F").and_then(Object::as_i64).unwrap_or(0);
            let hidden = flags & 0b10 != 0 || subtype == b"Popup";
            let ap = (!hidden).then(|| appearance_of(&doc, dict)).flatten();
            if let (Some(ap), Some(rect)) = (ap, rect_of(dict)) {
                if let Some(cm) = placement(&doc, ap, &rect) {
                    if let Ok(Object::Stream(s)) = doc.get_object_mut(ap) {
                        s.dict.set("Type", "XObject");
                        s.dict.set("Subtype", "Form");
                    }
                    let name = format!("OjFl{}_{}", id.0, id.1);
                    doc.add_xobject(page, name.as_bytes(), ap)?;
                    draws += &format!("q {cm} cm /{name} Do Q\n");
                }
            }
            any = true;
            doc.objects.remove(&id);
        }
        if draws.is_empty() && keep.len() == annots_of(&doc, page)?.len() {
            continue;
        }
        if keep.is_empty() {
            doc.get_dictionary_mut(page)?.remove(b"Annots");
        } else {
            set_annots(&mut doc, page, keep)?;
        }
        if !draws.is_empty() {
            // Existing content may leave the graphics state changed: wrap it in q … Q.
            let mut contents: Vec<Object> = match doc.get_dictionary(page)?.get(b"Contents") {
                Ok(Object::Reference(r)) => match doc.get_object(*r) {
                    Ok(Object::Array(a)) => a.clone(),
                    _ => vec![Object::Reference(*r)],
                },
                Ok(Object::Array(a)) => a.clone(),
                _ => vec![],
            };
            let open = doc.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));
            let close = doc.add_object(Stream::new(Dictionary::new(), format!("\nQ\n{draws}").into_bytes()));
            contents.insert(0, open.into());
            contents.push(close.into());
            doc.get_dictionary_mut(page)?.set("Contents", contents);
        }
    }
    if any {
        if let Ok(catalog) = doc.catalog_mut() {
            catalog.remove(b"AcroForm");
        }
    }
    doc.prune_objects();
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

/// The /AP /N stream, picking the /AS state for on/off widgets.
fn appearance_of(doc: &Document, annot: &Dictionary) -> Option<ObjectId> {
    let ap = doc.dereference(annot.get(b"AP").ok()?).ok()?.1.as_dict().ok()?;
    let n = ap.get(b"N").ok()?;
    let id = n.as_reference().ok()?;
    match doc.get_object(id).ok()? {
        Object::Stream(_) => Some(id),
        Object::Dictionary(states) => {
            let state = annot.get(b"AS").ok()?.as_name().ok()?;
            states.get(state).ok()?.as_reference().ok()
        }
        _ => None,
    }
}

/// `cm` operands mapping the appearance's (transformed) bounding box onto `rect`.
fn placement(doc: &Document, ap: ObjectId, rect: &Rect) -> Option<String> {
    let Object::Stream(s) = doc.get_object(ap).ok()? else { return None };
    let nums = |key: &[u8]| -> Option<Vec<f32>> { Some(s.dict.get(key).ok()?.as_array().ok()?.iter().filter_map(|o| o.as_float().ok()).collect()) };
    let b = nums(b"BBox").filter(|b| b.len() == 4)?;
    let m = nums(b"Matrix").filter(|m| m.len() == 6).unwrap_or(vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let pts = [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])].map(|(x, y)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]));
    let (x0, x1) = (pts.iter().map(|p| p.0).fold(f32::MAX, f32::min), pts.iter().map(|p| p.0).fold(f32::MIN, f32::max));
    let (y0, y1) = (pts.iter().map(|p| p.1).fold(f32::MAX, f32::min), pts.iter().map(|p| p.1).fold(f32::MIN, f32::max));
    if x1 - x0 < 1e-3 || y1 - y0 < 1e-3 {
        return None;
    }
    let (sx, sy) = (rect.w / (x1 - x0), rect.h / (y1 - y0));
    Some(format!("{sx:.5} 0 0 {sy:.5} {:.3} {:.3}", rect.x - x0 * sx, rect.y - y0 * sy))
}
