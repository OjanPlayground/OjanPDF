import { ref } from 'vue'
import { defineStore } from 'pinia'
import {
  fileName, useBackendTransport,
  type DocHandle, type DocxOptions, type JobEvent, type OfficeOptions, type OutputFile,
} from '../composables/useBackendTransport'
import { useDocuments } from './documents'
import { useOrganizer } from './organizer'

export interface JobItem {
  id: string
  name: string
  kind: 'pdf' | 'docx'
  state: JobEvent['state']
  progress: number
  error?: string
  result?: OutputFile
  /** What to do with a finished PDF: open it as a tab and/or append its pages to the organizer. */
  then?: 'open' | 'organize'
}

const finished = (j: { state: JobEvent['state'] }) => ['done', 'failed', 'cancelled'].includes(j.state)

export const useJobs = defineStore('jobs', () => {
  const transport = useBackendTransport()
  const docs = useDocuments()
  const org = useOrganizer()
  const jobs = ref<JobItem[]>([])
  // Events can beat the submit response (desktop); keep them until the job is known.
  const early = new Map<string, JobEvent>()
  let stop: (() => void) | null = null

  function watch() {
    stop?.()
    const active = jobs.value.filter((j) => !finished(j)).map((j) => j.id)
    stop = active.length ? transport.watchJobs(active, apply) : null
  }

  async function apply(e: JobEvent) {
    const job = jobs.value.find((j) => j.id === e.id)
    if (!job) return void early.set(e.id, e)
    if (finished(job)) return
    job.state = e.state
    if (e.progress !== undefined) job.progress = e.progress
    if (e.state === 'failed') job.error = e.error
    if (e.state === 'done' && e.output) {
      job.progress = 1
      const name = job.kind === 'docx' ? job.name : job.name.replace(/\.[^.]+$/, '') + '.pdf'
      job.result = transport.outputFile(e.output, name)
      if (job.kind === 'pdf' && job.then) {
        const doc: DocHandle | null = await docs.busy(() => transport.openOutput(e.output!, job.name))
        if (doc) {
          docs.add(doc)
          if (job.then === 'organize') org.add(doc)
        }
      }
    }
    if (finished(job)) watch()
  }

  function track(handles: { id: string; name: string }[], kind: JobItem['kind'], then?: JobItem['then']) {
    jobs.value.unshift(...handles.map((h) => ({ ...h, kind, then, state: 'queued' as const, progress: 0 })))
    watch()
    for (const h of handles) {
      const e = early.get(h.id)
      early.delete(h.id)
      if (e) apply(e)
    }
  }

  async function toPdf(files: (File | string)[], options: OfficeOptions, then?: JobItem['then']) {
    if (!files.length) return
    const handles = await docs.busy(() => transport.convertToPdf(files, options))
    if (handles) track(handles.map((h, i) => ({ ...h, name: h.name || fileName(files[i]) })), 'pdf', then)
  }

  async function toDocx(targets: DocHandle[], options: DocxOptions) {
    for (const doc of targets) {
      const handle = await docs.busy(() => transport.convertToDocx(doc, options))
      if (handle) track([handle], 'docx')
    }
  }

  const cancel = (id: string) => transport.cancelJob(id)
  const clearFinished = () => (jobs.value = jobs.value.filter((j) => !finished(j)))

  return { jobs, toPdf, toDocx, cancel, clearFinished }
})

export const defaultOfficeOptions = (): OfficeOptions => ({
  bookmarks: true, pdfa: false, compression: 'none', fit_sheet: false, sheets: null,
  paper: null, landscape: false, slides_per_page: 1, notes: false,
})
