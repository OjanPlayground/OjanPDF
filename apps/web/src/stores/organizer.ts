import { ref } from 'vue'
import { defineStore } from 'pinia'
import type { DocHandle } from '../composables/useBackendTransport'

export interface OrgPage { key: number; doc: DocHandle; index: number; rotation: number }

let nextKey = 0

/** Working page list of the Visual Page Manager; turned into a PDF by `transport.compose`. */
export const useOrganizer = defineStore('organizer', () => {
  const pages = ref<OrgPage[]>([])
  const selected = ref(new Set<number>())
  const bookmarks = ref(true)

  function add(doc: DocHandle) {
    pages.value.push(...Array.from({ length: doc.info.page_count }, (_, index) => ({ key: nextKey++, doc, index, rotation: 0 })))
  }

  /** Plain click selects one page; Cmd/Ctrl/Shift-click toggles it. */
  function select(key: number, additive: boolean) {
    if (!additive) selected.value.clear()
    if (additive && selected.value.has(key)) selected.value.delete(key)
    else selected.value.add(key)
  }

  function selectAll() {
    selected.value = new Set(pages.value.map((p) => p.key))
  }

  function rotate(delta: number) {
    for (const p of pages.value) if (selected.value.has(p.key)) p.rotation = (((p.rotation + delta) % 360) + 360) % 360
  }

  function duplicate() {
    pages.value = pages.value.flatMap((p) => (selected.value.has(p.key) ? [p, { ...p, key: nextKey++ }] : [p]))
  }

  function remove() {
    pages.value = pages.value.filter((p) => !selected.value.has(p.key))
    selected.value.clear()
  }

  function clear() {
    pages.value = []
    selected.value.clear()
  }

  return { pages, selected, bookmarks, add, select, selectAll, rotate, duplicate, remove, clear }
})
