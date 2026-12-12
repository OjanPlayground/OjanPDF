<script setup lang="ts">
import { onMounted, ref, watch } from 'vue'
import { onKeyStroke, useDropZone } from '@vueuse/core'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { isSupported, needsConversion, useBackendTransport } from './composables/useBackendTransport'
import { defaultOfficeOptions, useJobs } from './stores/jobs'
import ConvertPanel from './components/ConvertPanel.vue'
import { useDocuments } from './stores/documents'
import { useOrganizer } from './stores/organizer'
import PdfViewer from './components/PdfViewer.vue'
import PageOrganizer from './components/PageOrganizer.vue'
import SplitPanel from './components/SplitPanel.vue'
import PageEditor from './components/PageEditor.vue'
import EditInspector from './components/EditInspector.vue'
import { useEditor, type Tool } from './stores/editor'

const transport = useBackendTransport()
const docs = useDocuments()
const org = useOrganizer()
const jobs = useJobs()
const ed = useEditor()

// Another tab (or a newly opened file) starts a fresh edit history.
watch(() => docs.activeId, (id, old) => {
  if (id && old && !ed.owns(id)) ed.reset()
})

const typing = (e: KeyboardEvent) => e.target instanceof Element && !!e.target.closest('input, textarea, select, [contenteditable]')
onKeyStroke('z', (e) => {
  if (docs.view !== 'edit' || !(e.metaKey || e.ctrlKey) || typing(e)) return
  e.preventDefault()
  if (e.shiftKey) ed.redo()
  else ed.undo()
})
onKeyStroke('s', (e) => {
  if (docs.view !== 'edit' || !(e.metaKey || e.ctrlKey)) return
  e.preventDefault()
  ed.save()
})
const toolKeys: Record<string, Tool> = { v: 'select', h: 'highlight', n: 'note', t: 'text', p: 'ink', r: 'redact' }
onKeyStroke(Object.keys(toolKeys), (e) => {
  if (docs.view !== 'edit' || e.metaKey || e.ctrlKey || e.altKey || typing(e)) return
  ed.tool = toolKeys[e.key]
})

const password = ref('')
const passwordInput = ref<HTMLInputElement | null>(null)
watch(() => docs.locked, (l) => { if (l) { password.value = ''; setTimeout(() => passwordInput.value?.focus()) } })
async function submitPassword() {
  if (!(await docs.unlock(password.value))) docs.error = 'Kata sandi salah'
}
const dropTarget = ref<HTMLElement | null>(null)

onKeyStroke('o', (e) => {
  if (!(e.metaKey || e.ctrlKey)) return
  e.preventDefault()
  docs.open()
})

// Dropped files open as tabs (Office files are converted first); in organize mode their pages are
// also appended to the grid (hybrid merge). The Konversi view only queues conversions.
async function openDropped(src: File | string) {
  const name = typeof src === 'string' ? src : src.name
  if (needsConversion(name) || (docs.view === 'convert' && !name.toLowerCase().endsWith('.pdf'))) {
    return jobs.toPdf([src], defaultOfficeOptions(), docs.view === 'organize' ? 'organize' : docs.view === 'convert' ? undefined : 'open')
  }
  const doc = await docs.open(src)
  if (doc && docs.view === 'organize') org.add(doc)
}
// Web: HTML5 drop gives File objects. Desktop: Tauri intercepts drops and gives real paths.
const { isOverDropZone } = useDropZone(dropTarget, {
  onDrop: (files) => files?.filter((f) => isSupported(f.name) || needsConversion(f.name)).forEach(openDropped),
})
const isOverNative = ref(false)
onMounted(() => {
  if (transport.mode !== 'local') return
  getCurrentWebview().onDragDropEvent(({ payload }) => {
    isOverNative.value = payload.type === 'enter' || payload.type === 'over'
    if (payload.type === 'drop') payload.paths.filter((p) => isSupported(p) || needsConversion(p)).forEach(openDropped)
  })
})

function organize() {
  if (docs.active && !org.pages.length) org.add(docs.active)
  docs.view = 'organize'
}

const fmtSize = (pt: number) => `${Math.round((pt / 72) * 25.4)} mm`
</script>

<template>
  <div class="flex h-full flex-col bg-neutral-100 text-sm text-neutral-900 dark:bg-neutral-900 dark:text-neutral-100">
    <header class="flex h-11 shrink-0 items-center gap-3 border-b border-black/10 px-4 dark:border-white/10">
      <span class="font-semibold tracking-tight">OjanPDF</span>
      <span
        class="rounded-full px-2 py-0.5 text-xs font-medium"
        :class="transport.mode === 'local'
          ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
          : 'bg-sky-500/15 text-sky-700 dark:text-sky-300'"
      >
        {{ transport.mode === 'local' ? 'Local Offline' : 'Connected to Server' }}
      </span>
      <div class="ml-4 flex rounded-md bg-black/5 p-0.5 text-xs dark:bg-white/10" role="tablist">
        <button
          role="tab"
          class="rounded px-3 py-1"
          :class="docs.view === 'read' && 'bg-white shadow-sm dark:bg-neutral-700'"
          :aria-selected="docs.view === 'read'"
          @click="docs.view = 'read'"
        >Baca</button>
        <button
          role="tab"
          class="rounded px-3 py-1"
          :class="docs.view === 'organize' && 'bg-white shadow-sm dark:bg-neutral-700'"
          :aria-selected="docs.view === 'organize'"
          @click="organize"
        >Atur Halaman</button>
        <button
          role="tab"
          class="rounded px-3 py-1"
          :class="docs.view === 'edit' && 'bg-white shadow-sm dark:bg-neutral-700'"
          :aria-selected="docs.view === 'edit'"
          @click="docs.view = 'edit'"
        >Edit</button>
        <button
          role="tab"
          class="rounded px-3 py-1"
          :class="docs.view === 'convert' && 'bg-white shadow-sm dark:bg-neutral-700'"
          :aria-selected="docs.view === 'convert'"
          @click="docs.view = 'convert'"
        >Konversi<span v-if="jobs.jobs.some((j) => j.state === 'running' || j.state === 'queued')" class="ml-1 inline-block size-1.5 rounded-full bg-blue-500 align-middle" /></button>
      </div>
      <span v-if="docs.loading" class="text-xs text-neutral-500">Memproses…</span>
      <button
        class="ml-auto rounded-md bg-blue-600 px-3 py-1 font-medium text-white hover:bg-blue-700 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-600"
        @click="docs.open()"
      >
        Buka PDF <kbd class="ml-1 text-xs opacity-70">⌘O</kbd>
      </button>
    </header>

    <div class="flex min-h-0 flex-1">
      <aside class="w-56 shrink-0 overflow-y-auto border-r border-black/10 bg-white/60 p-2 backdrop-blur dark:border-white/10 dark:bg-neutral-800/60">
        <p class="px-2 pb-1 text-xs font-medium text-neutral-500">Dokumen</p>
        <p v-if="!docs.tabs.length" class="px-2 text-xs text-neutral-500">Belum ada file terbuka.</p>
        <div
          v-for="t in docs.tabs"
          :key="t.id"
          class="group flex items-center rounded-md"
          :class="t.id === docs.activeId ? 'bg-blue-600 text-white' : 'hover:bg-black/5 dark:hover:bg-white/10'"
        >
          <button class="min-w-0 flex-1 truncate px-2 py-1.5 text-left" :title="t.name" @click="docs.activeId = t.id; docs.view === 'edit' || (docs.view = 'read')">{{ t.name }}</button>
          <button class="px-2 opacity-60 hover:opacity-100" :aria-label="`Tutup ${t.name}`" @click="docs.close(t.id)">×</button>
        </div>
      </aside>

      <main ref="dropTarget" class="relative min-w-0 flex-1">
        <PageOrganizer v-if="docs.view === 'organize'" />
        <ConvertPanel v-else-if="docs.view === 'convert'" />
        <PageEditor v-else-if="docs.view === 'edit' && docs.active" :doc="docs.active" />
        <PdfViewer v-else-if="docs.active" :key="docs.active.id" :doc="docs.active" />
        <div v-else class="flex h-full flex-col items-center justify-center gap-2 text-neutral-500">
          <p class="text-base font-medium text-neutral-700 dark:text-neutral-300">Seret PDF ke sini</p>
          <p>atau tekan ⌘O untuk memilih file (PDF, PNG, JPG)</p>
        </div>
        <div
          v-if="isOverDropZone || isOverNative"
          class="pointer-events-none absolute inset-3 rounded-xl border-2 border-dashed border-blue-500 bg-blue-500/10"
        />
      </main>

      <aside class="w-64 shrink-0 overflow-y-auto border-l border-black/10 bg-white/60 p-4 backdrop-blur dark:border-white/10 dark:bg-neutral-800/60">
        <template v-if="docs.view === 'convert'">
          <p class="mb-3 text-xs font-medium text-neutral-500">Konversi</p>
          <p class="text-xs leading-relaxed text-neutral-500">
            Konversi Office memakai LibreOffice di {{ transport.mode === 'local' ? 'Mac ini' : 'server' }}; OCR memakai
            {{ transport.mode === 'local' ? 'Apple Vision' : 'mesin OCR server' }}. Hasil desktop disimpan di samping file aslinya.
          </p>
        </template>
        <EditInspector v-else-if="docs.view === 'edit' && docs.active" />
        <template v-else-if="docs.view === 'organize'">
          <p class="mb-3 text-xs font-medium text-neutral-500">Atur halaman</p>
          <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1.5">
            <dt class="text-neutral-500">Halaman</dt><dd>{{ org.pages.length }}</dd>
            <dt class="text-neutral-500">Dipilih</dt><dd>{{ org.selected.size }}</dd>
          </dl>
          <p class="mt-4 text-xs leading-relaxed text-neutral-500">
            Seret thumbnail untuk mengurutkan. Klik untuk memilih, ⌘/Shift-klik untuk memilih banyak, Delete untuk menghapus.
          </p>
        </template>
        <template v-else-if="docs.active">
          <p class="mb-3 text-xs font-medium text-neutral-500">Info dokumen</p>
          <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1.5">
            <dt class="text-neutral-500">Nama</dt><dd class="truncate" :title="docs.active.name">{{ docs.active.name }}</dd>
            <dt class="text-neutral-500">Judul</dt><dd class="truncate">{{ docs.active.info.title ?? '—' }}</dd>
            <dt class="text-neutral-500">Halaman</dt><dd>{{ docs.active.info.page_count }}</dd>
            <template v-if="docs.active.info.pages[0]">
              <dt class="text-neutral-500">Ukuran</dt>
              <dd>{{ fmtSize(docs.active.info.pages[0].width) }} × {{ fmtSize(docs.active.info.pages[0].height) }}</dd>
            </template>
          </dl>
          <hr class="my-4 border-black/10 dark:border-white/10" />
          <SplitPanel :key="docs.active.id" :doc="docs.active" />
        </template>
        <p v-else class="text-xs text-neutral-500">Inspector akan menampilkan detail dokumen aktif.</p>
      </aside>
    </div>

    <div v-if="docs.locked" class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4" role="dialog" aria-modal="true" aria-labelledby="pw-title">
      <form class="w-80 rounded-xl bg-white p-4 shadow-2xl dark:bg-neutral-800" @submit.prevent="submitPassword">
        <h2 id="pw-title" class="font-semibold">PDF terkunci</h2>
        <p class="mt-1 mb-3 truncate text-xs text-neutral-500" :title="docs.locked.docName">{{ docs.locked.docName }} butuh kata sandi.</p>
        <input ref="passwordInput" v-model="password" type="password" autocomplete="current-password" aria-label="Kata sandi" class="w-full rounded border border-black/15 bg-transparent px-2 py-1.5 dark:border-white/20" />
        <div class="mt-3 flex justify-end gap-2">
          <button type="button" class="rounded px-3 py-1.5 hover:bg-black/5 dark:hover:bg-white/10" @click="docs.locked = null">Batal</button>
          <button class="rounded bg-blue-600 px-3 py-1.5 font-medium text-white hover:bg-blue-700">Buka</button>
        </div>
      </form>
    </div>

    <div
      v-if="docs.error || docs.notice"
      role="status"
      class="fixed bottom-4 right-4 max-w-sm cursor-pointer rounded-lg px-4 py-2 text-white shadow-lg"
      :class="docs.error ? 'bg-red-600' : 'bg-emerald-600'"
      @click="docs.error = docs.notice = null"
    >
      {{ docs.error ?? docs.notice }}
    </div>
  </div>
</template>
