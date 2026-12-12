//! Anything-to-PDF: Office files through headless LibreOffice, images through PDFium.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::{jobs::JobCtx, parse_ranges, Engine, PageRef, Source};

pub const OFFICE_EXTS: &[&str] = &["doc", "docx", "odt", "rtf", "txt", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp"];
pub const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "heic", "heif"];

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Paper {
    A3,
    A4,
    Letter,
    Legal,
}

impl Paper {
    fn points(self, landscape: bool) -> (f32, f32) {
        let (w, h) = match self {
            Paper::A3 => (842.0, 1191.0),
            Paper::A4 => (595.0, 842.0),
            Paper::Letter => (612.0, 792.0),
            Paper::Legal => (612.0, 1008.0),
        };
        if landscape { (h, w) } else { (w, h) }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Compression {
    None,
    Print,
    Ebook,
    Screen,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct OfficeOptions {
    pub bookmarks: bool,
    pub pdfa: bool,
    pub compression: Compression,
    /// Excel: whole sheet on one page.
    pub fit_sheet: bool,
    /// Excel: sheet numbers to keep, e.g. "1, 3-4" (implies `fit_sheet`: one page per sheet).
    pub sheets: Option<String>,
    /// Re-fit every page onto this paper size.
    pub paper: Option<Paper>,
    pub landscape: bool,
    /// PowerPoint handout: 1, 2, 4, 6 or 9 slides per page.
    pub slides_per_page: u8,
    /// PowerPoint: export notes pages (slide + speaker notes).
    pub notes: bool,
}

impl Default for OfficeOptions {
    fn default() -> Self {
        Self {
            bookmarks: true,
            pdfa: false,
            compression: Compression::None,
            fit_sheet: false,
            sheets: None,
            paper: None,
            landscape: false,
            slides_per_page: 1,
            notes: false,
        }
    }
}

fn ext(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn soffice() -> PathBuf {
    if let Some(p) = std::env::var_os("SOFFICE_PATH") {
        return p.into();
    }
    let mac = Path::new("/Applications/LibreOffice.app/Contents/MacOS/soffice");
    if mac.exists() { mac.into() } else { "soffice".into() }
}

/// `--convert-to` argument with LibreOffice's JSON filter options (LibreOffice 7.4+).
fn filter_arg(kind: &str, o: &OfficeOptions) -> String {
    let mut opts = vec![("ExportBookmarks", "boolean", o.bookmarks.to_string())];
    if o.pdfa {
        opts.push(("SelectPdfVersion", "long", "2".into())); // PDF/A-2b
    }
    match o.compression {
        Compression::None => {}
        c => {
            let (dpi, quality) = match c {
                Compression::Print => (300, 90),
                Compression::Ebook => (150, 80),
                _ => (96, 60),
            };
            opts.push(("ReduceImageResolution", "boolean", "true".into()));
            opts.push(("MaxImageResolution", "long", dpi.to_string()));
            opts.push(("Quality", "long", quality.to_string()));
        }
    }
    if kind == "calc" && (o.fit_sheet || o.sheets.is_some()) {
        opts.push(("SinglePageSheets", "boolean", "true".into()));
    }
    if kind == "impress" && o.notes {
        opts.push(("ExportNotesPages", "boolean", "true".into()));
        opts.push(("ExportOnlyNotesPages", "boolean", "true".into()));
    }
    let json: Vec<String> = opts.iter().map(|(k, t, v)| format!(r#""{k}":{{"type":"{t}","value":"{v}"}}"#)).collect();
    format!("pdf:{kind}_pdf_Export:{{{}}}", json.join(","))
}

fn office_kind(ext: &str) -> &'static str {
    match ext {
        "xls" | "xlsx" | "ods" | "csv" => "calc",
        "ppt" | "pptx" | "odp" => "impress",
        _ => "writer",
    }
}

/// Runs headless LibreOffice once; each run gets its own profile so runs can be parallel.
async fn run_soffice(input: &Path, filter: &str, work: &Path) -> Result<PathBuf> {
    let profile = work.join("profile");
    let mut cmd = tokio::process::Command::new(soffice());
    cmd.arg(format!("-env:UserInstallation=file://{}", profile.display()))
        .args(["--headless", "--norestore", "--nolockcheck", "--nodefault", "--convert-to", filter, "--outdir"])
        .arg(work)
        .arg(input)
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(300), cmd.output())
        .await
        .context("LibreOffice timed out after 5 minutes")?
        .context("LibreOffice (soffice) not found: install LibreOffice or set SOFFICE_PATH")?;
    let pdf = work.join(input.file_stem().context("input has no name")?).with_extension("pdf");
    if !out.status.success() || !pdf.exists() {
        bail!("LibreOffice could not convert the file: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(pdf)
}

/// HEIC → JPEG with the platform tool (`sips` on macOS, `heif-convert` from libheif elsewhere).
async fn heic_to_jpeg(input: &Path, work: &Path) -> Result<PathBuf> {
    let out = work.join("image.jpg");
    let status = if cfg!(target_os = "macos") {
        tokio::process::Command::new("sips").args(["-s", "format", "jpeg"]).arg(input).arg("--out").arg(&out).output().await?
    } else {
        tokio::process::Command::new("heif-convert").arg(input).arg(&out).output().await?
    };
    anyhow::ensure!(status.status.success() && out.exists(), "cannot read HEIC image");
    Ok(out)
}

/// Converts `input` (picked by extension) to PDF bytes, applying `opts`. LibreOffice runs are retried once.
pub async fn convert_to_pdf(engine: Arc<Mutex<Engine>>, input: &Path, opts: &OfficeOptions, ctx: &JobCtx) -> Result<Vec<u8>> {
    let ext = ext(input);
    let work = std::env::temp_dir().join(format!("ojanpdf-convert-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&work).await?;
    let result = async {
        let pdf: PathBuf = if OFFICE_EXTS.contains(&ext.as_str()) {
            let filter = filter_arg(office_kind(&ext), opts);
            match run_soffice(input, &filter, &work).await {
                Ok(p) => p,
                // Retry transient LibreOffice crashes, not a missing installation.
                Err(first) if !ctx.is_cancelled() && first.downcast_ref::<std::io::Error>().is_none() => {
                    ctx.progress(0.1);
                    run_soffice(input, &filter, &work).await.with_context(|| format!("retry failed (first error: {first:#})"))?
                }
                Err(e) => return Err(e),
            }
        } else if ext == "heic" || ext == "heif" {
            heic_to_jpeg(input, &work).await?
        } else if IMAGE_EXTS.contains(&ext.as_str()) || ext == "pdf" {
            input.to_path_buf()
        } else {
            bail!("unsupported file type .{ext}");
        };
        ctx.progress(0.8);

        let opts = opts.clone();
        let kind = office_kind(&ext);
        tokio::task::spawn_blocking(move || {
            let engine = engine.lock().unwrap_or_else(|e| e.into_inner());
            post_process(&engine, &pdf, kind, &opts)
        })
        .await?
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&work).await;
    result
}

/// Sheet selection, N-up handouts and paper re-fitting, all done with PDFium after conversion.
fn post_process(engine: &Engine, pdf: &Path, kind: &str, o: &OfficeOptions) -> Result<Vec<u8>> {
    let source = Source { path: pdf.to_path_buf(), name: String::new() };
    let page_count = engine.info(pdf)?.page_count;
    let pages: Vec<usize> = match (&o.sheets, kind) {
        // One page per sheet (SinglePageSheets), so sheet N is page N.
        (Some(sheets), "calc") => parse_ranges(sheets, page_count)?.concat(),
        _ => (0..page_count).collect(),
    };
    let refs: Vec<PageRef> = pages.iter().map(|&i| PageRef { src: 0, index: i as u16, rotation: 0 }).collect();
    let mut bytes = engine.compose(std::slice::from_ref(&source), &refs, false)?;

    let (rows, cols) = match o.slides_per_page {
        0 | 1 => (1, 1),
        2 => (2, 1),
        3 => (3, 1),
        4 => (2, 2),
        6 => (3, 2),
        9 => (3, 3),
        n => bail!("{n} slides per page is not supported (use 1, 2, 3, 4, 6 or 9)"),
    };
    if kind == "impress" && (rows, cols) != (1, 1) {
        let (w, h) = o.paper.unwrap_or(Paper::A4).points(o.landscape);
        bytes = engine.nup(&bytes, rows, cols, w, h)?;
    } else if let Some(paper) = o.paper {
        let (w, h) = paper.points(o.landscape);
        bytes = engine.nup(&bytes, 1, 1, w, h)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{jobs::{JobQueue, JobState}, tests::{shared, text_pdf}};

    /// Fake `soffice` that "converts" by copying a ready PDF, failing on its first call to exercise the retry.
    #[tokio::test]
    async fn office_pipeline_with_stub_soffice() {
        let dir = std::env::temp_dir().join(format!("core-engine-office-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = {
            let engine = shared();
            let engine = engine.lock().unwrap();
            let src = text_pdf(&engine, "office-fixture", &[(72.0, 700.0, 12.0, "Sheet")]);
            // Three "sheets" = three pages.
            let p = |i| PageRef { src: 0, index: 0, rotation: i * 0 };
            let three = engine.compose(&[src], &[p(0), p(1), p(2)], false).unwrap();
            let path = dir.join("fixture.pdf");
            std::fs::write(&path, three).unwrap();
            path
        };
        let stub = dir.join("soffice");
        std::fs::write(&stub, format!(r#"#!/bin/sh
marker="{dir}/tried"
if [ ! -f "$marker" ]; then touch "$marker"; exit 1; fi
while [ $# -gt 0 ]; do case "$1" in --outdir) out="$2"; shift;; *) last="$1";; esac; shift; done
name=$(basename "$last"); cp "{fixture}" "$out/${{name%.*}}.pdf"
"#, dir = dir.display(), fixture = fixture.display())).unwrap();
        std::process::Command::new("chmod").arg("+x").arg(&stub).status().unwrap();
        std::env::set_var("SOFFICE_PATH", &stub);
        let input = dir.join("Laporan.xlsx");
        std::fs::write(&input, b"not really excel").unwrap();

        let queue = JobQueue::new(2);
        let mut rx = queue.subscribe();
        let opts = OfficeOptions { sheets: Some("1, 3".into()), paper: Some(Paper::A4), landscape: true, ..Default::default() };
        let (engine, out) = (shared(), dir.join("out.pdf"));
        let out2 = out.clone();
        let id = queue.submit("Laporan.xlsx", move |ctx| async move {
            let pdf = convert_to_pdf(engine, &input, &opts, &ctx).await?;
            std::fs::write(&out2, pdf)?;
            Ok("ok".into())
        });
        let state = loop {
            let e = rx.recv().await.unwrap();
            if e.id == id && !matches!(e.state, JobState::Queued | JobState::Running { .. }) {
                break e.state;
            }
        };
        assert_eq!(state, JobState::Done { output: "ok".into() });
        let info = shared().lock().unwrap().info(&out).unwrap();
        assert_eq!(info.page_count, 2, "sheets 1 and 3 kept");
        assert_eq!((info.pages[0].width, info.pages[0].height), (842.0, 595.0), "re-fitted to A4 landscape");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_options() {
        let o = OfficeOptions { pdfa: true, compression: Compression::Ebook, sheets: Some("1".into()), ..Default::default() };
        let f = filter_arg("calc", &o);
        assert!(f.starts_with("pdf:calc_pdf_Export:{"), "{f}");
        for key in [r#""SelectPdfVersion":{"type":"long","value":"2"}"#, r#""MaxImageResolution":{"type":"long","value":"150"}"#, r#""SinglePageSheets""#] {
            assert!(f.contains(key), "{f} misses {key}");
        }
        assert!(!filter_arg("writer", &o).contains("SinglePageSheets"));
        let notes = filter_arg("impress", &OfficeOptions { notes: true, ..Default::default() });
        assert!(notes.contains("ExportOnlyNotesPages"));
    }
}
