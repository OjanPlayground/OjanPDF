use std::{
    convert::Infallible,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{header, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use core_engine::{
    docx::DocxOptions,
    edit::{EditRequest, PageObjects},
    secure,
    jobs::{JobEvent, JobQueue},
    ocr::OcrProvider,
    office::{self, OfficeOptions},
    DocInfo, Engine, PageRef, Source, SplitMode,
};
use futures_util::{stream, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tower_http::{
    services::{ServeDir, ServeFile},
    trace::TraceLayer,
};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    engine: Arc<Mutex<Engine>>,
    jobs: JobQueue,
    ocr: Arc<dyn OcrProvider>,
    dir: PathBuf,
}

impl AppState {
    fn doc_path(&self, id: Uuid) -> PathBuf {
        self.dir.join(id.to_string())
    }

    fn source(&self, id: Uuid, name: String) -> Result<Source, AppError> {
        let path = self.doc_path(id);
        if !path.exists() {
            return Err(AppError(StatusCode::NOT_FOUND, "document expired or not found".into()));
        }
        Ok(Source { path, name })
    }

    async fn store(&self, bytes: &[u8]) -> Result<Uuid, AppError> {
        let id = Uuid::new_v4();
        tokio::fs::write(self.doc_path(id), bytes).await?;
        Ok(id)
    }

    /// PDFium is not thread-safe, so jobs run one at a time on a blocking thread.
    async fn run<T, F>(&self, f: F) -> Result<T, AppError>
    where
        T: Send + 'static,
        F: FnOnce(&Engine) -> anyhow::Result<T> + Send + 'static,
    {
        let engine = self.engine.clone();
        Ok(tokio::task::spawn_blocking(move || f(&engine.lock().unwrap_or_else(|e| e.into_inner()))).await??)
    }
}

struct AppError(StatusCode, String);

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        let e = e.into();
        tracing::warn!("{e:#}");
        Self(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}"))
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

#[derive(Serialize)]
struct Uploaded {
    id: Uuid,
    name: String,
    /// None while `locked`: the client must call /unlock with the password first.
    info: Option<DocInfo>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    locked: bool,
}

impl Uploaded {
    fn new(id: Uuid, name: String, info: DocInfo) -> Self {
        Self { id, name, info: Some(info), locked: false }
    }
}

async fn upload(State(s): State<AppState>, mut form: Multipart) -> Result<Json<Uploaded>, AppError> {
    while let Some(field) = form.next_field().await? {
        if field.name() != Some("file") {
            continue;
        }
        let name = field.file_name().unwrap_or("document.pdf").to_owned();
        // shortcut: buffers the whole upload in RAM (capped by MAX_UPLOAD_MB); stream to disk if the cap grows.
        let bytes = field.bytes().await?;
        let id = s.store(&bytes).await?;
        let path = s.doc_path(id);
        return match s.run(move |e| Ok(if e.needs_password(&path) { None } else { Some(e.info(&path)?) })).await {
            Ok(Some(info)) => Ok(Json(Uploaded::new(id, name, info))),
            Ok(None) => Ok(Json(Uploaded { id, name, info: None, locked: true })),
            Err(_) => {
                let _ = tokio::fs::remove_file(s.doc_path(id)).await;
                Err(AppError(StatusCode::UNSUPPORTED_MEDIA_TYPE, "file is not a readable PDF or image".into()))
            }
        };
    }
    Err(AppError(StatusCode::BAD_REQUEST, "missing `file` field".into()))
}

#[derive(Deserialize)]
struct PageQuery {
    width: Option<u16>,
}

async fn page(
    State(s): State<AppState>,
    Path((id, index)): Path<(Uuid, u16)>,
    Query(q): Query<PageQuery>,
) -> Result<Response, AppError> {
    let path = s.source(id, String::new())?.path;
    let width = q.width.unwrap_or(1200).clamp(64, 4000);
    let png = s.run(move |e| e.render_png(&path, index, width)).await?;
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "private, max-age=3600")], png).into_response())
}

#[derive(Deserialize)]
struct SourceRef {
    id: Uuid,
    name: String,
}

#[derive(Deserialize)]
struct ComposeReq {
    sources: Vec<SourceRef>,
    pages: Vec<PageRef>,
    #[serde(default)]
    bookmarks: bool,
    name: String,
}

async fn compose(State(s): State<AppState>, Json(req): Json<ComposeReq>) -> Result<Json<Uploaded>, AppError> {
    let sources = req.sources.into_iter().map(|r| s.source(r.id, r.name)).collect::<Result<Vec<_>, _>>()?;
    let (pages, bookmarks) = (req.pages, req.bookmarks);
    let pdf = s.run(move |e| e.compose(&sources, &pages, bookmarks)).await?;
    let id = s.store(&pdf).await?;
    let path = s.doc_path(id);
    let info = s.run(move |e| e.info(&path)).await?;
    Ok(Json(Uploaded::new(id, req.name, info)))
}

async fn page_objects(State(s): State<AppState>, Path((id, index)): Path<(Uuid, u16)>) -> Result<Json<PageObjects>, AppError> {
    let path = s.source(id, String::new())?.path;
    Ok(Json(s.run(move |e| e.page_objects(&path, index)).await?))
}

#[derive(Deserialize)]
struct EditReq {
    name: String,
    #[serde(flatten)]
    request: EditRequest,
}

#[derive(Serialize)]
struct Edited {
    #[serde(flatten)]
    doc: Uploaded,
    size_before: u64,
    size_after: u64,
}

/// Applies edits and stores the result as a new document (the original stays for undo).
async fn edit(State(s): State<AppState>, Path(id): Path<Uuid>, Json(req): Json<EditReq>) -> Result<Json<Edited>, AppError> {
    let path = s.source(id, String::new())?.path;
    let size_before = tokio::fs::metadata(&path).await?.len();
    let request = req.request;
    let pdf = s.run(move |e| e.edit(&path, &request)).await?;
    let new = s.store(&pdf).await?;
    let new_path = s.doc_path(new);
    // Protected output can't be opened without the password: report it as locked.
    let info = s.run(move |e| Ok(if e.needs_password(&new_path) { None } else { Some(e.info(&new_path)?) })).await?;
    let locked = info.is_none();
    Ok(Json(Edited { doc: Uploaded { id: new, name: req.name, info, locked }, size_before, size_after: pdf.len() as u64 }))
}

#[derive(Deserialize)]
struct UnlockReq {
    name: String,
    password: String,
}

async fn unlock(State(s): State<AppState>, Path(id): Path<Uuid>, Json(req): Json<UnlockReq>) -> Result<Json<Uploaded>, AppError> {
    let bytes = tokio::fs::read(s.source(id, String::new())?.path).await?;
    let plain = secure::unlock(&bytes, &req.password).map_err(|_| AppError(StatusCode::FORBIDDEN, "wrong password".into()))?;
    let new = s.store(&plain).await?;
    let path = s.doc_path(new);
    let info = s.run(move |e| e.info(&path)).await?;
    Ok(Json(Uploaded::new(new, req.name, info)))
}

#[derive(Deserialize)]
struct SplitReq {
    name: String,
    mode: SplitMode,
}

#[derive(Serialize)]
struct Stored {
    id: Uuid,
    name: String,
}

async fn split(State(s): State<AppState>, Path(id): Path<Uuid>, Json(req): Json<SplitReq>) -> Result<Json<Vec<Stored>>, AppError> {
    let source = s.source(id, req.name.clone())?;
    let parts = s.run(move |e| e.split(&source, &req.mode)).await?;
    let stem = req.name.strip_suffix(".pdf").unwrap_or(&req.name).to_owned();
    let mut out = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        out.push(Stored { id: s.store(part).await?, name: format!("{stem}-{}.pdf", i + 1) });
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct DownloadQuery {
    name: Option<String>,
}

async fn download(State(s): State<AppState>, Path(id): Path<Uuid>, Query(q): Query<DownloadQuery>) -> Result<Response, AppError> {
    let path = s.source(id, String::new())?.path;
    let bytes = tokio::fs::read(path).await?;
    // Header-safe ASCII fallback name; the full name goes in RFC 5987 filename*.
    let name = q.name.unwrap_or_else(|| "document.pdf".into());
    let ascii: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "-_. ".contains(c) { c } else { '_' }).collect();
    let encoded: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let disposition = format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}");
    let mime = if name.to_lowercase().ends_with(".docx") {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    } else {
        "application/pdf"
    };
    Ok(([(header::CONTENT_TYPE, mime.to_owned()), (header::CONTENT_DISPOSITION, disposition)], bytes).into_response())
}

#[derive(Serialize)]
struct Doc {
    id: Uuid,
    info: DocInfo,
}

async fn doc_info(State(s): State<AppState>, Path(id): Path<Uuid>) -> Result<Json<Doc>, AppError> {
    let path = s.source(id, String::new())?.path;
    Ok(Json(Doc { id, info: s.run(move |e| e.info(&path)).await? }))
}

#[derive(Serialize)]
struct Job {
    id: Uuid,
    name: String,
}

/// Batch Office/image → PDF. Fields: `options` (JSON, optional, first) and one or more `file`s.
async fn convert_to_pdf(State(s): State<AppState>, mut form: Multipart) -> Result<Json<Vec<Job>>, AppError> {
    let mut opts = OfficeOptions::default();
    let mut jobs = Vec::new();
    while let Some(field) = form.next_field().await? {
        match field.name() {
            Some("options") => opts = serde_json::from_str(&field.text().await?)?,
            Some("file") => {
                let name = field.file_name().unwrap_or("document").to_owned();
                let ext = std::path::Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                if !office::OFFICE_EXTS.contains(&ext.as_str()) && !office::IMAGE_EXTS.contains(&ext.as_str()) && ext != "pdf" {
                    return Err(AppError(StatusCode::UNSUPPORTED_MEDIA_TYPE, format!("{name}: unsupported file type")));
                }
                // Own folder per job, keeping the original name: LibreOffice picks the importer from
                // the extension and shows the file name (e.g. as a CSV's sheet name). Cleanup matches the UUID folder.
                let job_dir = s.dir.join(Uuid::new_v4().to_string());
                tokio::fs::create_dir(&job_dir).await?;
                let safe: String = name.chars().map(|c| if c.is_alphanumeric() || " ._-()".contains(c) { c } else { '_' }).collect();
                let input = job_dir.join(safe.trim_start_matches('.'));
                tokio::fs::write(&input, field.bytes().await?).await?;
                let (st, opts) = (s.clone(), opts.clone());
                let id = s.jobs.submit(name.clone(), move |ctx| async move {
                    let pdf = office::convert_to_pdf(st.engine.clone(), &input, &opts, &ctx).await;
                    let _ = tokio::fs::remove_dir_all(&job_dir).await;
                    let id = st.store(&pdf?).await.map_err(|e| anyhow::anyhow!(e.1))?;
                    Ok(id.to_string())
                });
                jobs.push(Job { id, name });
            }
            _ => {}
        }
    }
    Ok(Json(jobs))
}

#[derive(Deserialize)]
struct DocxReq {
    name: String,
    #[serde(default)]
    options: DocxOptions,
}

async fn convert_to_docx(State(s): State<AppState>, Path(id): Path<Uuid>, Json(req): Json<DocxReq>) -> Result<Json<Job>, AppError> {
    let path = s.source(id, String::new())?.path;
    let st = s.clone();
    let job = s.jobs.submit(req.name.clone(), move |ctx| async move {
        let (engine, ocr, opts) = (st.engine.clone(), st.ocr.clone(), req.options);
        let docx = tokio::task::spawn_blocking(move || {
            let engine = engine.lock().unwrap_or_else(|e| e.into_inner());
            engine.pdf_to_docx(&path, &opts, ocr.as_ref(), &|p| {
                ctx.progress(p);
                !ctx.is_cancelled()
            })
        })
        .await??;
        Ok(st.store(&docx).await.map_err(|e| anyhow::anyhow!(e.1))?.to_string())
    });
    Ok(Json(Job { id: job, name: req.name }))
}

#[derive(Deserialize)]
struct JobsQuery {
    ids: String,
}

/// SSE for the given comma-separated job ids only (ids are unguessable, so they act as access keys).
async fn job_events(State(s): State<AppState>, Query(q): Query<JobsQuery>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let ids: Vec<Uuid> = q.ids.split(',').filter_map(|i| i.parse().ok()).collect();
    let wanted = move |e: &JobEvent| ids.contains(&e.id);
    let rx = s.jobs.subscribe();
    let snapshot: Vec<JobEvent> = s.jobs.snapshot().into_iter().filter(&wanted).collect();
    let live = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(e) => return Some((e, rx)),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            }
        }
    });
    let events = stream::iter(snapshot)
        .chain(live.filter(move |e| std::future::ready(wanted(e))))
        .map(|e| Ok(Event::default().json_data(e).expect("serialisable")));
    Sse::new(events).keep_alive(KeepAlive::default())
}

async fn cancel_job(State(s): State<AppState>, Path(id): Path<Uuid>) -> StatusCode {
    if s.jobs.cancel(id) { StatusCode::NO_CONTENT } else { StatusCode::NOT_FOUND }
}

/// Privacy: uploaded PDFs are deleted permanently once older than the TTL.
async fn cleanup(dir: PathBuf, ttl: Duration) {
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    loop {
        tick.tick().await;
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else { continue };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let expired = entry
                .metadata()
                .await
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age > ttl);
            // Only touch files this server created (named by UUID).
            let ours = path.file_stem().and_then(|n| n.to_str()).is_some_and(|n| Uuid::parse_str(n).is_ok());
            if expired && ours {
                let _ = if path.is_dir() { tokio::fs::remove_dir_all(&path).await } else { tokio::fs::remove_file(&path).await };
            }
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    let env = |k: &str, default: &str| std::env::var(k).unwrap_or_else(|_| default.to_owned());
    let dir = PathBuf::from(env("DATA_DIR", &std::env::temp_dir().join("ojanpdf").to_string_lossy()));
    let web_dist = PathBuf::from(env("WEB_DIST", "apps/web/dist"));
    let max_upload_mb: usize = env("MAX_UPLOAD_MB", "100").parse()?;
    let ttl = Duration::from_secs(env("FILE_TTL_MINUTES", "30").parse::<u64>()? * 60);
    let addr: SocketAddr = env("BIND", "0.0.0.0:8080").parse()?;
    std::fs::create_dir_all(&dir)?;

    let workers: usize = env("WORKERS", "2").parse()?;
    let ocr: Arc<dyn OcrProvider> = Arc::from(core_engine::ocr::default_provider());
    tracing::info!("OCR provider: {}, conversion workers: {workers}", ocr.name());
    let state = AppState { engine: Arc::new(Mutex::new(Engine::new()?)), jobs: JobQueue::new(workers), ocr, dir: dir.clone() };
    tokio::spawn(cleanup(dir.clone(), ttl));

    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/api/docs", post(upload))
        .route("/api/docs/{id}/pages/{index}", get(page))
        .route("/api/docs/{id}/download", get(download))
        .route("/api/docs/{id}/split", post(split))
        .route("/api/docs/{id}/edit", post(edit))
        .route("/api/docs/{id}/unlock", post(unlock))
        .route("/api/docs/{id}/pages/{index}/objects", get(page_objects))
        .route("/api/compose", post(compose))
        .route("/api/docs/{id}", get(doc_info))
        .route("/api/docs/{id}/docx", post(convert_to_docx))
        .route("/api/convert/pdf", post(convert_to_pdf))
        .route("/api/jobs/events", get(job_events))
        .route("/api/jobs/{id}/cancel", post(cancel_job))
        .layer(DefaultBodyLimit::max(max_upload_mb * 1024 * 1024))
        .fallback_service(ServeDir::new(&web_dist).fallback(ServeFile::new(web_dist.join("index.html"))))
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    tracing::info!("OjanPDF server on http://{addr} (data dir {}, TTL {ttl:?})", dir.display());
    axum::serve(tokio::net::TcpListener::bind(addr).await?, app).await?;
    Ok(())
}
