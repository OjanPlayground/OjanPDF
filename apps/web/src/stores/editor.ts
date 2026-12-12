import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import { useBackendTransport, type DocHandle, type EditOp, type EditRequest, type OutputFile, type PageObject, type PageObjects } from '../composables/useBackendTransport'
import { useDocuments } from './documents'

export type Tool =
  | 'select' | 'highlight' | 'underline' | 'strikeout' | 'squiggly' | 'note' | 'text' | 'callout'
  | 'rect' | 'ellipse' | 'line' | 'arrow' | 'ink' | 'image' | 'stamp' | 'signature' | 'link' | 'redact'

/** One undo step: the document version plus the edits not yet applied to it. */
interface Snapshot { doc: DocHandle; ops: EditOp[] }

export const useEditor = defineStore('editor', () => {
  const transport = useBackendTransport()
  const docs = useDocuments()
  const tool = ref<Tool>('select')
  const page = ref(0)
  const color = ref<[number, number, number]>([220, 38, 38])
  const strokeWidth = ref(2)
  const fontSize = ref(14)
  /** Data URL placed by the image/stamp/signature tools. */
  const stamp = ref<string | null>(null)
  const past = ref<Snapshot[]>([])
  const future = ref<Snapshot[]>([])
  const ops = ref<EditOp[]>([])
  const lastResult = ref<{ sizeBefore: number; sizeAfter: number } | null>(null)
  /** A protected result: not viewable, only saved. */
  const protectedFile = ref<OutputFile | null>(null)

  /** Selectable content of the current page, as loaded (indices refer to it). */
  const objects = ref<PageObjects | null>(null)
  const selected = ref<PageObject | null>(null)

  const dirty = computed(() => ops.value.length > 0)

  function snapshot(): Snapshot {
    return { doc: docs.active!, ops: [...ops.value] }
  }

  function commit(change: () => void) {
    past.value.push(snapshot())
    future.value = []
    change()
  }

  const add = (...items: EditOp[]) => commit(() => ops.value.push(...items))
  const removeAt = (i: number) => commit(() => ops.value.splice(i, 1))
  /** Form values replace an earlier value for the same field instead of stacking. */
  function setField(page: number, annotation: number, value: string | boolean) {
    commit(() => {
      ops.value = ops.value.filter((o) => !(o.op === 'field' && o.page === page && o.annotation === annotation))
      ops.value.push({ op: 'field', page, annotation, value })
    })
  }

  function restore(s: Snapshot) {
    if (docs.active && s.doc.id !== docs.active.id) docs.replace(docs.active.id, s.doc)
    ops.value = s.ops
  }
  function undo() {
    const s = past.value.pop()
    if (!s) return
    future.value.push(snapshot())
    restore(s)
  }
  function redo() {
    const s = future.value.pop()
    if (!s) return
    past.value.push(snapshot())
    restore(s)
  }

  /** Sends pending edits (plus `extra`) to the engine; the result becomes the tab's document. */
  async function apply(extra: Partial<EditRequest> & { ops?: EditOp[] } = {}) {
    const doc = docs.active
    if (!doc) return null
    const request: EditRequest = { ...extra, ops: [...ops.value, ...(extra.ops ?? [])] }
    if (!request.ops.length && !request.compress && !request.protect) return null
    const result = await docs.busy(() => transport.edit(doc, request))
    if (!result) return null
    lastResult.value = { sizeBefore: result.sizeBefore, sizeAfter: result.sizeAfter }
    if (!result.doc) {
      protectedFile.value = result.file // keep editing the unprotected version
      return result
    }
    past.value.push(snapshot())
    future.value = []
    ops.value = []
    versions.add(doc.id).add(result.doc.id)
    docs.replace(doc.id, result.doc)
    return result
  }

  /** Applies anything pending, then saves (desktop) or downloads (web). */
  async function save() {
    const doc = docs.active
    if (!doc) return
    let file: OutputFile = transport.mode === 'local' ? { name: doc.name, path: doc.id } : transport.outputFile(doc.id, doc.name)
    if (dirty.value) {
      const r = await apply()
      if (!r) return
      file = r.file
    }
    if (await docs.busy(() => transport.save(file))) docs.notice = transport.mode === 'local' ? 'Tersimpan' : 'Unduhan dimulai'
  }

  /** Whether `id` is a version of the document the editor history is about. */
  const versions = new Set<string>()
  const owns = (id: string) => versions.has(id)

  /** Called when the active document changes outside the editor (other tab). */
  function reset() {
    past.value = []
    future.value = []
    ops.value = []
    versions.clear()
    page.value = 0
    selected.value = null
    lastResult.value = null
    protectedFile.value = null
  }

  return {
    tool, page, objects, selected, color, strokeWidth, fontSize, stamp, ops, past, future, dirty, lastResult, protectedFile,
    add, removeAt, setField, undo, redo, apply, save, reset, owns,
  }
})
