import { computed, ref } from 'vue'
import { defineStore } from 'pinia'
import { LockedError, useBackendTransport, type DocHandle } from '../composables/useBackendTransport'

export const useDocuments = defineStore('documents', () => {
  const transport = useBackendTransport()
  const tabs = ref<DocHandle[]>([])
  const activeId = ref<string | null>(null)
  const view = ref<'read' | 'edit' | 'organize' | 'convert'>('read')
  /** An encrypted PDF waiting for its password. */
  const locked = ref<LockedError | null>(null)
  const loading = ref(0)
  const error = ref<string | null>(null)
  const notice = ref<string | null>(null)

  const active = computed(() => tabs.value.find((t) => t.id === activeId.value) ?? null)

  function add(doc: DocHandle) {
    const existing = tabs.value.findIndex((t) => t.id === doc.id)
    if (existing >= 0) tabs.value[existing] = doc // file may have been overwritten on disk
    else tabs.value.push(doc)
    activeId.value = doc.id
    return doc
  }

  /** Runs a backend call with the shared loading/error state; resolves to null on failure. */
  async function busy<T>(task: () => Promise<T>): Promise<T | null> {
    loading.value++
    error.value = null
    try {
      return await task()
    } catch (e) {
      error.value = e instanceof Error ? e.message : String(e)
      return null
    } finally {
      loading.value--
    }
  }

  const open = (src?: File | string) => busy(async () => {
    try {
      const doc = await transport.open(src)
      return doc && add(doc)
    } catch (e) {
      if (!(e instanceof LockedError)) throw e
      locked.value = e
      return null
    }
  })

  /** Resolves to false on a wrong password (the prompt stays open). */
  async function unlock(password: string) {
    const target = locked.value
    if (!target) return false
    const doc = await busy(() => transport.unlock(target, password))
    if (!doc) return false
    locked.value = null
    error.value = null
    add(doc)
    return true
  }

  /** Swaps a tab's document for an edited version, keeping its place. */
  function replace(oldId: string, doc: DocHandle) {
    const i = tabs.value.findIndex((t) => t.id === oldId)
    if (i < 0) tabs.value.push(doc)
    else tabs.value[i] = doc
    activeId.value = doc.id
  }

  function close(id: string) {
    const i = tabs.value.findIndex((t) => t.id === id)
    if (i < 0) return
    tabs.value.splice(i, 1)
    if (activeId.value === id) activeId.value = tabs.value[Math.min(i, tabs.value.length - 1)]?.id ?? null
  }

  return { tabs, activeId, active, view, loading, error, notice, locked, add, busy, open, unlock, replace, close }
})
