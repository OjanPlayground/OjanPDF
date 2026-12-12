#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use core_engine::{
    docx::DocxOptions,
    edit::{EditRequest, PageObjects},
    secure,
    jobs::JobQueue,
    ocr::OcrProvider,
    office::{self, OfficeOptions},
    unique_path, DocInfo, Engine, PageRef, Source, SplitMode,
};
use tauri::{Emitter, Manager};
use percent_encoding::percent_decode_str;
use tauri::http::{header, Response, StatusCode, Uri};

type SharedEngine = Arc<Mutex<Engine>>;

fn lock(e: &Mutex<Engine>) -> MutexGuard<'_, Engine> {
    e.lock().unwrap_or_else(|p| p.into_inner())
}

/// Fails with exactly "PASSWORD_REQUIRED" for encrypted PDFs (the UI then asks for it).
#[tauri::command]
async fn open_pdf(path: String, engine: tauri::State<'_, SharedEngine>) -> Result<DocInfo, String> {
    job(&engine, move |e| {
        anyhow::ensure!(!e.needs_password(path.as_ref()), "PASSWORD_REQUIRED");
        e.info(path.as_ref())
    })
    .await
}

/// Edits and unlocks write working copies here; "Simpan" copies one to where the user picks.
fn work_copy() -> anyhow::Result<PathBuf> {
    let dir = std::env::temp_dir().join("ojanpdf-work");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{}.pdf", uuid::Uuid::new_v4())))
}

#[derive(serde::Serialize)]
struct Edited {
    path: PathBuf,
    info: Option<DocInfo>,
    locked: bool,
    size_before: u64,
    size_after: u64,
}

#[tauri::command]
async fn edit(path: PathBuf, request: EditRequest, engine: tauri::State<'_, SharedEngine>) -> Result<Edited, String> {
    job(&engine, move |e| {
        let size_before = std::fs::metadata(&path)?.len();
        let pdf = e.edit(&path, &request)?;
        let out = work_copy()?;
        std::fs::write(&out, &pdf)?;
        let locked = e.needs_password(&out);
        let info = if locked { None } else { Some(e.info(&out)?) };
        Ok(Edited { path: out, info, locked, size_before, size_after: pdf.len() as u64 })
    })
    .await
}

#[tauri::command]
async fn page_objects(path: PathBuf, page: u16, engine: tauri::State<'_, SharedEngine>) -> Result<PageObjects, String> {
    job(&engine, move |e| e.page_objects(&path, page)).await
}

#[tauri::command]
async fn unlock_pdf(path: PathBuf, password: String, engine: tauri::State<'_, SharedEngine>) -> Result<(PathBuf, DocInfo), String> {
    job(&engine, move |e| {
        let plain = secure::unlock(&std::fs::read(&path)?, &password).map_err(|_| anyhow::anyhow!("wrong password"))?;
        let out = work_copy()?;
        std::fs::write(&out, plain)?;
        Ok((out.clone(), e.info(&out)?))
    })
    .await
}

/// Copies a working copy to the path chosen in the save dialog.
#[tauri::command]
async fn save_copy(from: PathBuf, to: PathBuf) -> Result<(), String> {
    tokio::fs::copy(&from, &to).await.map(|_| ()).map_err(|e| e.to_string())
}

/// Runs an engine job on a blocking thread and flattens errors for the frontend.
async fn job<T: Send + 'static>(
    engine: &tauri::State<'_, SharedEngine>,
    f: impl FnOnce(&Engine) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    let engine = engine.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&lock(&engine)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn compose(
    sources: Vec<Source>,
    pages: Vec<PageRef>,
    bookmarks: bool,
    out: PathBuf,
    engine: tauri::State<'_, SharedEngine>,
) -> Result<(), String> {
    job(&engine, move |e| Ok(std::fs::write(&out, e.compose(&sources, &pages, bookmarks)?)?)).await
}

/// Writes each part as `<stem>-<n>.pdf` in `out_dir`, never overwriting an existing file.
#[tauri::command]
async fn split(
    source: Source,
    mode: SplitMode,
    out_dir: PathBuf,
    engine: tauri::State<'_, SharedEngine>,
) -> Result<Vec<PathBuf>, String> {
    job(&engine, move |e| {
        let stem = Path::new(&source.name).file_stem().map_or("document".into(), |s| s.to_string_lossy().into_owned());
        let mut written = Vec::new();
        for (n, part) in e.split(&source, &mode)?.into_iter().enumerate() {
            let path = unique_path(&out_dir, &format!("{stem}-{}", n + 1), "pdf");
            std::fs::write(&path, part)?;
            written.push(path);
        }
        Ok(written)
    })
    .await
}

struct Converters {
    jobs: JobQueue,
    ocr: Arc<dyn OcrProvider>,
}

#[derive(serde::Serialize)]
struct Job {
    id: String,
    name: String,
}

fn stem(path: &Path) -> String {
    path.file_stem().map_or("document".into(), |s| s.to_string_lossy().into_owned())
}

/// Office/images → PDF next to each source file; progress arrives as `job` events.
/// `async` so it runs on Tauri's tokio runtime: sync commands run on the main thread, where
/// the job queue's `tokio::spawn` panics.
#[tauri::command]
async fn convert_files(
    paths: Vec<PathBuf>,
    options: OfficeOptions,
    engine: tauri::State<'_, SharedEngine>,
    conv: tauri::State<'_, Converters>,
) -> Result<Vec<Job>, String> {
    Ok(paths
        .into_iter()
        .map(|input| {
            let (engine, opts) = (engine.inner().clone(), options.clone());
            let name = input.file_name().map_or("document".into(), |n| n.to_string_lossy().into_owned());
            let id = conv.jobs.submit(name.clone(), move |ctx| async move {
                let pdf = office::convert_to_pdf(engine, &input, &opts, &ctx).await?;
                let out = unique_path(input.parent().unwrap_or(Path::new(".")), &stem(&input), "pdf");
                tokio::fs::write(&out, pdf).await?;
                Ok(out.to_string_lossy().into_owned())
            });
            Job { id: id.to_string(), name }
        })
        .collect())
}

/// PDF → DOCX written next to the PDF.
#[tauri::command]
async fn convert_to_docx(
    path: PathBuf,
    options: DocxOptions,
    engine: tauri::State<'_, SharedEngine>,
    conv: tauri::State<'_, Converters>,
) -> Result<Job, String> {
    let (engine, ocr) = (engine.inner().clone(), conv.ocr.clone());
    let name = format!("{}.docx", stem(&path));
    let id = conv.jobs.submit(name.clone(), move |ctx| async move {
        let out = unique_path(path.parent().unwrap_or(Path::new(".")), &stem(&path), "docx");
        let written = out.clone();
        tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<()> {
            let docx = lock(&engine).pdf_to_docx(&path, &options, ocr.as_ref(), &|p| {
                ctx.progress(p);
                !ctx.is_cancelled()
            })?;
            Ok(std::fs::write(&written, docx)?)
        })
        .await??;
        Ok(out.to_string_lossy().into_owned())
    });
    Ok(Job { id: id.to_string(), name })
}

#[tauri::command]
fn cancel_job(id: String, conv: tauri::State<'_, Converters>) -> bool {
    id.parse().is_ok_and(|id| conv.jobs.cancel(id))
}

/// `pdfpage://localhost/<url-encoded absolute path>?page=N&width=W` → PNG
fn render_page(engine: &Mutex<Engine>, uri: &Uri) -> anyhow::Result<Vec<u8>> {
    let path = percent_decode_str(uri.path().trim_start_matches('/')).decode_utf8()?;
    let (mut page, mut width) = (0u16, 1200u16);
    for pair in uri.query().unwrap_or_default().split('&') {
        match pair.split_once('=') {
            Some(("page", v)) => page = v.parse()?,
            Some(("width", v)) => width = v.parse::<u16>()?.clamp(64, 4000),
            _ => {}
        }
    }
    lock(engine).render_png(std::path::Path::new(&*path), page, width)
}

fn main() {
    let engine: SharedEngine = Arc::new(Mutex::new(Engine::new().expect("PDFium not found (see README)")));
    let protocol_engine = engine.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(engine)
        .manage(Converters { jobs: JobQueue::new(2), ocr: Arc::from(core_engine::ocr::default_provider()) })
        .setup(|app| {
            // Forward job progress to the webview.
            let mut rx = app.state::<Converters>().jobs.subscribe();
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(event) => {
                            let _ = handle.emit("job", event);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            });
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("pdfpage", move |_ctx, request, responder| {
            let engine = protocol_engine.clone();
            let uri = request.uri().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let response = match render_page(&engine, &uri) {
                    Ok(png) => Response::builder().header(header::CONTENT_TYPE, "image/png").body(png),
                    Err(e) => Response::builder().status(StatusCode::BAD_REQUEST).body(format!("{e:#}").into_bytes()),
                };
                responder.respond(response.expect("valid response"));
            });
        })
        .invoke_handler(tauri::generate_handler![open_pdf, compose, split, convert_files, convert_to_docx, cancel_job, edit, page_objects, unlock_pdf, save_copy])
        .run(tauri::generate_context!())
        .expect("error while running OjanPDF");
}
