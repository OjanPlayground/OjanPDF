<script setup lang="ts">
import { computed } from 'vue'
import draggable from 'vuedraggable'
import { onKeyStroke } from '@vueuse/core'
import { useBackendTransport } from '../composables/useBackendTransport'
import { useDocuments } from '../stores/documents'
import { useOrganizer } from '../stores/organizer'
import { defaultOfficeOptions, useJobs } from '../stores/jobs'
import { fileName, isSupported } from '../composables/useBackendTransport'

const transport = useBackendTransport()
const docs = useDocuments()
const org = useOrganizer()
const jobs = useJobs()

const sources = computed(() => [...new Set(org.pages.map((p) => p.doc))])
const outputName = computed(() =>
  sources.value.length === 1 ? sources.value[0].name.replace(/\.\w+$/, '') + '-edit.pdf' : 'Gabungan.pdf')

// Hybrid merge: PDFs/images go straight in, Office files are converted first.
async function addFile() {
  const doc = await docs.open()
  if (doc) org.add(doc)
}

async function addOffice() {
  const files = await transport.pickConvertible()
  for (const f of files.filter((f) => isSupported(fileName(f)))) {
    const doc = await docs.open(f)
    if (doc) org.add(doc)
  }
  await jobs.toPdf(files.filter((f) => !isSupported(fileName(f))), defaultOfficeOptions(), 'organize')
}

async function save() {
  const doc = await docs.busy(() => transport.compose(org.pages, org.bookmarks, outputName.value))
  if (!doc) return
  docs.add(doc)
  docs.notice = `Tersimpan: ${doc.name} (${doc.info.page_count} halaman)`
}

const typing = (e: KeyboardEvent) => e.target instanceof Element && e.target.closest('input, textarea, select')
onKeyStroke(['Delete', 'Backspace'], (e) => {
  if (typing(e) || !org.selected.size) return
  e.preventDefault()
  org.remove()
})
onKeyStroke('a', (e) => {
  if (typing(e) || !(e.metaKey || e.ctrlKey)) return
  e.preventDefault()
  org.selectAll()
})

const btn = 'rounded-md px-2.5 py-1 hover:bg-black/5 disabled:opacity-40 disabled:hover:bg-transparent dark:hover:bg-white/10'
</script>

<template>
  <div class="flex h-full flex-col">
    <div class="flex flex-wrap items-center gap-1 border-b border-black/10 px-3 py-2 dark:border-white/10">
      <button :class="btn" @click="addFile">+ Tambah PDF/gambar</button>
      <button :class="btn" title="Word, Excel, PowerPoint dikonversi dulu lalu ditambahkan" @click="addOffice">+ Tambah Office</button>
      <span class="mx-1 h-5 w-px bg-black/10 dark:bg-white/10" />
      <button :class="btn" :disabled="!org.selected.size" title="Putar ke kiri" @click="org.rotate(-90)">⟲ Kiri</button>
      <button :class="btn" :disabled="!org.selected.size" title="Putar ke kanan" @click="org.rotate(90)">⟳ Kanan</button>
      <button :class="btn" :disabled="!org.selected.size" @click="org.duplicate()">Duplikat</button>
      <button :class="btn" :disabled="!org.selected.size" title="Hapus (Delete)" @click="org.remove()">Hapus</button>
      <button :class="btn" :disabled="!org.pages.length" @click="org.selectAll()">Pilih semua</button>
      <button :class="btn" :disabled="!org.pages.length" @click="org.clear()">Kosongkan</button>
      <label class="ml-auto flex items-center gap-1.5 text-xs text-neutral-600 dark:text-neutral-300">
        <input v-model="org.bookmarks" type="checkbox" class="accent-blue-600" />
        Bookmark otomatis per file
      </label>
      <button
        class="ml-2 rounded-md bg-blue-600 px-3 py-1 font-medium text-white hover:bg-blue-700 disabled:opacity-40"
        :disabled="!org.pages.length || docs.loading > 0"
        @click="save"
      >
        Simpan PDF
      </button>
    </div>

    <div v-if="!org.pages.length" class="flex flex-1 flex-col items-center justify-center gap-2 text-neutral-500">
      <p class="text-base font-medium text-neutral-700 dark:text-neutral-300">Seret PDF, gambar, atau file Office ke sini</p>
      <p>Semua halaman bisa diurutkan, diputar, diduplikat, dihapus, lalu digabung jadi satu PDF.</p>
    </div>

    <!-- shortcut: every thumbnail is a DOM node (images lazy-load); virtualise if 2000+ page sets get slow. -->
    <draggable
      v-else
      v-model="org.pages"
      item-key="key"
      :animation="150"
      ghost-class="opacity-30"
      class="grid flex-1 content-start gap-x-4 gap-y-5 overflow-y-auto p-5 [grid-template-columns:repeat(auto-fill,minmax(140px,1fr))]"
    >
      <template #item="{ element: p, index: i }">
        <button
          class="group flex flex-col items-center gap-1.5 rounded-lg p-2 text-xs outline-none focus-visible:ring-2 focus-visible:ring-blue-500"
          :class="org.selected.has(p.key) ? 'bg-blue-500/15' : 'hover:bg-black/5 dark:hover:bg-white/5'"
          :aria-pressed="org.selected.has(p.key)"
          @click="org.select(p.key, $event.metaKey || $event.ctrlKey || $event.shiftKey)"
        >
          <div class="flex aspect-square w-full items-center justify-center">
            <img
              :src="transport.pageUrl(p.doc, p.index, 280)"
              :alt="`${p.doc.name} halaman ${p.index + 1}`"
              loading="lazy"
              draggable="false"
              class="max-h-full max-w-full bg-white shadow ring-1 transition-transform"
              :class="org.selected.has(p.key) ? 'ring-2 ring-blue-500' : 'ring-black/10'"
              :style="{ transform: `rotate(${p.rotation}deg)` }"
            />
          </div>
          <span class="font-medium tabular-nums">{{ i + 1 }}</span>
          <span class="w-full truncate text-center text-neutral-500" :title="p.doc.name">
            {{ p.doc.name }} · hal {{ p.index + 1 }}
          </span>
        </button>
      </template>
    </draggable>
  </div>
</template>
