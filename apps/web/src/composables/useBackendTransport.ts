import { convertFileSrc, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog'

/** As displayed (after `rotation`, clockwise degrees). */
export interface PageSize { width: number; height: number; rotation: number }
export interface DocInfo { page_count: number; title: string | null; pages: PageSize[] }
/** `id` is the absolute file path on desktop, the upload UUID on the server. */
export interface DocHandle { id: string; name: string; info: DocInfo }
/** One output page: page `index` of `doc`, rotated clockwise by `rotation` degrees. */
export interface PageSpec { doc: DocHandle; index: number; rotation: number }
export type SplitMode =
  | { kind: 'ranges'; ranges: string }
  | { kind: 'every'; n: number }
  | { kind: 'max_size'; bytes: number }
  | { kind: 'bookmarks' }
/** A produced file: a download link (web) or a path on disk (desktop). */
export interface OutputFile { name: string; href?: string; path?: string }

export interface JobHandle { id: string; name: string }
export interface JobEvent {
  id: string
  name: string
  state: 'queued' | 'running' | 'done' | 'failed' | 'cancelled'
  progress?: number
  /** Doc id (server) or file path (desktop). */
  output?: string
  error?: string
}
export interface OfficeOptions {
  bookmarks: boolean
  pdfa: boolean
  compression: 'none' | 'print' | 'ebook' | 'screen'
  fit_sheet: boolean
  sheets: string | null
  paper: 'a3' | 'a4' | 'letter' | 'legal' | null
  landscape: boolean
  slides_per_page: number
  notes: boolean
}
/** PDF user space: points, origin bottom-left, `y` is the bottom edge. */
export interface Rect { x: number; y: number; w: number; h: number }
export type Rgb = [number, number, number]
export interface StampSpec {
  text?: string; image?: string; anchor?: 'top_left' | 'top_center' | 'top_right' | 'center' | 'bottom_left' | 'bottom_center' | 'bottom_right'
  size?: number; color?: Rgb; opacity?: number; rotation?: number; margin?: number; pages?: string | null
  bates_start?: number; bates_digits?: number
}
export type EditOp =
  | { op: 'markup'; page: number; kind: 'highlight' | 'underline' | 'strikeout' | 'squiggly'; rects: Rect[]; color: Rgb }
  | { op: 'note'; page: number; x: number; y: number; text: string; color: Rgb }
  | { op: 'link'; page: number; rect: Rect; url?: string; target_page?: number }
  | { op: 'ink'; page: number; strokes: [number, number][][]; color: Rgb; width: number; opacity?: number }
  | { op: 'shape'; page: number; kind: 'rect' | 'ellipse' | 'line' | 'arrow'; rect: Rect; stroke: Rgb; fill?: Rgb | null; width: number }
  | { op: 'text'; page: number; x: number; y: number; text: string; size: number; color: Rgb; font?: 'helvetica' | 'times' | 'courier'; bold?: boolean }
  | { op: 'image'; page: number; rect: Rect; data: string }
  | { op: 'edit_text'; page: number; object: number; text: string }
  | { op: 'move_object'; page: number; object: number; rect: Rect; rotation?: number }
  | { op: 'delete_object'; page: number; object: number }
  | { op: 'replace_image'; page: number; object: number; data: string }
  | { op: 'field'; page: number; annotation: number; value: string | boolean }
  | { op: 'redact'; page: number; rect: Rect }
  | ({ op: 'stamp' } & StampSpec)
  | { op: 'flatten' }
export interface Protect { user_password: string; owner_password: string; allow_print: boolean; allow_copy: boolean; allow_edit: boolean }
export interface EditRequest { ops: EditOp[]; compress?: 'low' | 'medium' | 'high' | null; protect?: Protect | null }
export interface PageObject { index: number; kind: 'text' | 'image'; rect: Rect; text?: string; font_size?: number; color?: Rgb }
export interface FormField {
  annotation: number; kind: 'text' | 'checkbox' | 'radio' | 'combo' | 'list'; name: string; rect: Rect
  value: string | null; checked: boolean | null; options: string[]
}
export interface PageObjects { objects: PageObject[]; fields: FormField[]; segments: { rect: Rect; text: string }[] }
/** `doc` is null when the result is password-protected (it can only be saved, not viewed). */
export interface EditResult { doc: DocHandle | null; file: OutputFile; sizeBefore: number; sizeAfter: number }
/** Thrown by `open` for encrypted PDFs; pass it to `unlock` with the password. */
export class LockedError extends Error {
  constructor(public id: string, public docName: string) { super(`${docName} dikunci dengan kata sandi`) }
}

export interface DocxOptions { layout: boolean; pages: string | null; ocr: 'auto' | 'off' | 'force'; langs: string[] }

export interface BackendTransport {
  mode: 'local' | 'server'
  /** Opens a PDF/image from a dropped File (web), a path (desktop), or a picker when `src` is omitted. */
  open(src?: File | string): Promise<DocHandle | null>
  pageUrl(doc: DocHandle, index: number, width: number): string
  /** Builds a new PDF from `pages`; resolves to the saved result, or null if the user cancelled. */
  compose(pages: PageSpec[], bookmarks: boolean, name: string): Promise<DocHandle | null>
  split(doc: DocHandle, mode: SplitMode): Promise<OutputFile[] | null>
  /** File picker for Office documents and images (multiple). */
  pickConvertible(): Promise<(File | string)[]>
  convertToPdf(files: (File | string)[], options: OfficeOptions): Promise<JobHandle[]>
  convertToDocx(doc: DocHandle, options: DocxOptions): Promise<JobHandle>
  cancelJob(id: string): Promise<void>
  /** Streams events for `ids` (desktop: all jobs); returns a stop function. */
  watchJobs(ids: string[], onEvent: (e: JobEvent) => void): () => void
  /** Opens a finished PDF job output as a document. */
  openOutput(output: string, name: string): Promise<DocHandle>
  outputFile(output: string, name: string): OutputFile
  pageObjects(doc: DocHandle, page: number): Promise<PageObjects>
  /** Applies edits into a new working document; the original is left untouched (undo). */
  edit(doc: DocHandle, request: EditRequest): Promise<EditResult>
  unlock(locked: LockedError, password: string): Promise<DocHandle>
  /** Desktop: save dialog + copy. Web: download. */
  save(file: OutputFile): Promise<boolean>
}

export const SUPPORTED = ['pdf', 'png', 'jpg', 'jpeg']
export const CONVERTIBLE = ['doc', 'docx', 'odt', 'rtf', 'txt', 'xls', 'xlsx', 'ods', 'csv', 'ppt', 'pptx', 'odp', 'png', 'jpg', 'jpeg', 'heic', 'heif']
const extOf = (name: string) => name.split('.').pop()?.toLowerCase() ?? ''
export const isSupported = (name: string) => SUPPORTED.includes(extOf(name))
/** Needs a conversion job before it can be opened (Office, HEIC). */
export const needsConversion = (name: string) => CONVERTIBLE.includes(extOf(name)) && !isSupported(name)
export const fileName = (f: File | string) => (typeof f === 'string' ? basename(f) : f.name)
function basename(path: string) {
  return path.split(/[\\/]/).pop() ?? path
}
const stemOf = (name: string) => name.replace(/\.[^.]+$/, '')

/** Dedupes source documents and turns pages into engine page refs. */
function toRefs(pages: PageSpec[]) {
  const sources: DocHandle[] = []
  const refs = pages.map(({ doc, index, rotation }) => {
    let src = sources.indexOf(doc)
    if (src < 0) src = sources.push(doc) - 1
    return { src, index, rotation }
  })
  return { sources, refs }
}

const tauriTransport: BackendTransport = {
  mode: 'local',
  async open(src) {
    const path = typeof src === 'string'
      ? src
      : await openDialog({ multiple: false, filters: [{ name: 'PDF & gambar', extensions: SUPPORTED }] })
    if (!path) return null
    try {
      const info = await invoke<DocInfo>('open_pdf', { path })
      return { id: path, name: basename(path), info }
    } catch (e) {
      if (e === 'PASSWORD_REQUIRED') throw new LockedError(path, basename(path))
      throw e
    }
  },
  // Pages come from the `pdfpage://` protocol: rendered straight from the local file, no IPC copy.
  pageUrl: (doc, index, width) => `${convertFileSrc(doc.id, 'pdfpage')}?page=${index}&width=${width}`,
  async compose(pages, bookmarks, name) {
    const out = await saveDialog({ defaultPath: name, filters: [{ name: 'PDF', extensions: ['pdf'] }] })
    if (!out) return null
    const { sources, refs } = toRefs(pages)
    await invoke('compose', { sources: sources.map((d) => ({ path: d.id, name: d.name })), pages: refs, bookmarks, out })
    return this.open(out)
  },
  async split(doc, mode) {
    const outDir = await openDialog({ directory: true, title: 'Pilih folder untuk hasil split' })
    if (!outDir) return null
    const paths = await invoke<string[]>('split', { source: { path: doc.id, name: doc.name }, mode, outDir })
    return paths.map((path) => ({ name: basename(path), path }))
  },
  async pickConvertible() {
    const paths = await openDialog({ multiple: true, filters: [{ name: 'Office & gambar', extensions: CONVERTIBLE }] })
    return paths ?? []
  },
  convertToPdf: (files, options) => invoke('convert_files', { paths: files, options }),
  convertToDocx: (doc, options) => invoke('convert_to_docx', { path: doc.id, options }),
  async cancelJob(id) {
    await invoke('cancel_job', { id })
  },
  watchJobs(_ids, onEvent) {
    const unlisten = listen<JobEvent>('job', (e) => onEvent(e.payload))
    return () => void unlisten.then((stop) => stop())
  },
  async openOutput(output) {
    return (await this.open(output))!
  },
  outputFile: (output) => ({ name: basename(output), path: output }),
  pageObjects: (doc, page) => invoke('page_objects', { path: doc.id, page }),
  async edit(doc, request) {
    const r = await invoke<{ path: string; info: DocInfo | null; size_before: number; size_after: number }>('edit', { path: doc.id, request })
    return {
      doc: r.info && { id: r.path, name: doc.name, info: r.info },
      file: { name: doc.name, path: r.path },
      sizeBefore: r.size_before,
      sizeAfter: r.size_after,
    }
  },
  async unlock(locked, password) {
    const [path, info] = await invoke<[string, DocInfo]>('unlock_pdf', { path: locked.id, password })
    return { id: path, name: locked.docName, info }
  },
  async save(file) {
    const to = await saveDialog({ defaultPath: file.name, filters: [{ name: 'PDF', extensions: ['pdf'] }] })
    if (!to) return false
    await invoke('save_copy', { from: file.path, to })
    return true
  },
}

function pickFiles(exts: string[], multiple: boolean): Promise<File[]> {
  return new Promise((resolve) => {
    const input = Object.assign(document.createElement('input'), { type: 'file', multiple, accept: exts.map((e) => `.${e}`).join(',') })
    input.addEventListener('change', () => resolve([...(input.files ?? [])]))
    input.addEventListener('cancel', () => resolve([]))
    input.click()
  })
}

async function api<T>(url: string, init: RequestInit): Promise<T> {
  const res = await fetch(url, init)
  if (!res.ok) throw new Error((await res.json().catch(() => null))?.error ?? `Request gagal (${res.status})`)
  return res.json()
}
const postJson = <T>(url: string, body: unknown) =>
  api<T>(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })
const downloadUrl = (id: string, name: string) => `/api/docs/${id}/download?name=${encodeURIComponent(name)}`

const httpTransport: BackendTransport = {
  mode: 'server',
  async open(src) {
    const file = src instanceof File ? src : (await pickFiles(SUPPORTED, false))[0]
    if (!file) return null
    const body = new FormData()
    body.append('file', file)
    const doc = await api<DocHandle & { locked?: boolean }>('/api/docs', { method: 'POST', body })
    if (doc.locked) throw new LockedError(doc.id, doc.name)
    return doc
  },
  pageUrl: (doc, index, width) => `/api/docs/${doc.id}/pages/${index}?width=${width}`,
  async compose(pages, bookmarks, name) {
    const { sources, refs } = toRefs(pages)
    const doc = await postJson<DocHandle>('/api/compose', {
      sources: sources.map((d) => ({ id: d.id, name: d.name })), pages: refs, bookmarks, name,
    })
    Object.assign(document.createElement('a'), { href: downloadUrl(doc.id, doc.name), download: doc.name }).click()
    return doc
  },
  async split(doc, mode) {
    const parts = await postJson<{ id: string; name: string }[]>(`/api/docs/${doc.id}/split`, { name: doc.name, mode })
    return parts.map((p) => ({ name: p.name, href: downloadUrl(p.id, p.name) }))
  },
  pickConvertible: () => pickFiles(CONVERTIBLE, true),
  convertToPdf(files, options) {
    const body = new FormData()
    body.append('options', JSON.stringify(options)) // must precede the files
    for (const f of files) if (f instanceof File) body.append('file', f)
    return api('/api/convert/pdf', { method: 'POST', body })
  },
  convertToDocx: (doc, options) =>
    postJson(`/api/docs/${doc.id}/docx`, { name: `${stemOf(doc.name)}.docx`, options }),
  async cancelJob(id) {
    await fetch(`/api/jobs/${id}/cancel`, { method: 'POST' })
  },
  watchJobs(ids, onEvent) {
    const source = new EventSource(`/api/jobs/events?ids=${ids.join(',')}`)
    source.onmessage = (e) => onEvent(JSON.parse(e.data))
    return () => source.close()
  },
  async openOutput(output, name) {
    const doc = await api<{ id: string; info: DocInfo }>(`/api/docs/${output}`, {})
    return { ...doc, name: `${stemOf(name)}.pdf` }
  },
  outputFile: (output, name) => ({ name, href: downloadUrl(output, name) }),
  pageObjects: (doc, page) => api(`/api/docs/${doc.id}/pages/${page}/objects`, {}),
  async edit(doc, request) {
    const r = await postJson<{ id: string; name: string; info: DocInfo | null; size_before: number; size_after: number }>(
      `/api/docs/${doc.id}/edit`, { name: doc.name, ...request })
    return {
      doc: r.info && { id: r.id, name: r.name, info: r.info },
      file: { name: r.name, href: downloadUrl(r.id, r.name) },
      sizeBefore: r.size_before,
      sizeAfter: r.size_after,
    }
  },
  unlock: (locked, password) => postJson(`/api/docs/${locked.id}/unlock`, { name: locked.docName, password }),
  async save(file) {
    Object.assign(document.createElement('a'), { href: file.href, download: file.name }).click()
    return true
  },
}

const transport = '__TAURI_INTERNALS__' in window ? tauriTransport : httpTransport

export function useBackendTransport(): BackendTransport {
  return transport
}
