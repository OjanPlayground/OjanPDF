<script setup lang="ts">
import { computed, reactive, ref } from 'vue'
import { useBackendTransport, type DocxOptions } from '../composables/useBackendTransport'
import { useDocuments } from '../stores/documents'
import { defaultOfficeOptions, useJobs } from '../stores/jobs'

const transport = useBackendTransport()
const docs = useDocuments()
const jobs = useJobs()

const office = reactive(defaultOfficeOptions())
const docx = reactive<DocxOptions>({ layout: true, pages: null, ocr: 'auto', langs: ['id', 'en'] })
const pdfDocs = computed(() => docs.tabs.filter((t) => t.name.toLowerCase().endsWith('.pdf')))
const picked = ref<string[]>([])

async function pickAndConvert() {
  await jobs.toPdf(await transport.pickConvertible(), { ...office, sheets: office.sheets?.trim() || null })
}

function toWord() {
  const targets = pdfDocs.value.filter((d) => picked.value.includes(d.id))
  jobs.toDocx(targets.length ? targets : docs.active ? [docs.active] : [], { ...docx, pages: docx.pages?.trim() || null })
}

const stateLabel = { queued: 'Antre', running: 'Memproses', done: 'Selesai', failed: 'Gagal', cancelled: 'Dibatalkan' }
const field = 'rounded-md border border-black/15 bg-white px-2 py-1 dark:border-white/15 dark:bg-neutral-900'
const card = 'rounded-xl border border-black/10 bg-white/70 p-4 dark:border-white/10 dark:bg-neutral-800/60'
</script>

<template>
  <div class="h-full overflow-y-auto p-5">
    <div class="mx-auto grid max-w-5xl gap-4 lg:grid-cols-2">
      <section :class="card" aria-labelledby="to-pdf">
        <h2 id="to-pdf" class="mb-1 font-semibold">Office &amp; gambar → PDF</h2>
        <p class="mb-3 text-xs text-neutral-500">Word, Excel, PowerPoint, PNG, JPG, HEIC. Bisa banyak file sekaligus, atau seret ke jendela ini.</p>

        <fieldset class="mb-3 grid grid-cols-2 gap-x-4 gap-y-2">
          <legend class="mb-1 text-xs font-medium text-neutral-500">Umum</legend>
          <label class="flex items-center gap-2"><input v-model="office.bookmarks" type="checkbox" class="accent-blue-600" /> Pertahankan bookmark</label>
          <label class="flex items-center gap-2"><input v-model="office.pdfa" type="checkbox" class="accent-blue-600" /> PDF/A (arsip)</label>
          <label class="flex flex-col gap-1">Kompresi
            <select v-model="office.compression" :class="field">
              <option value="none">Tanpa kompresi</option>
              <option value="print">Cetak (300 dpi)</option>
              <option value="ebook">E-book (150 dpi)</option>
              <option value="screen">Layar (96 dpi)</option>
            </select>
          </label>
          <label class="flex flex-col gap-1">Ukuran kertas
            <select v-model="office.paper" :class="field">
              <option :value="null">Sesuai dokumen</option>
              <option value="a4">A4</option>
              <option value="a3">A3</option>
              <option value="letter">Letter</option>
              <option value="legal">Legal</option>
            </select>
          </label>
          <label class="col-span-2 flex items-center gap-2"><input v-model="office.landscape" type="checkbox" class="accent-blue-600" :disabled="!office.paper && office.slides_per_page < 2" /> Landscape</label>
        </fieldset>

        <fieldset class="mb-3 grid grid-cols-2 gap-x-4 gap-y-2">
          <legend class="mb-1 text-xs font-medium text-neutral-500">Excel</legend>
          <label class="col-span-2 flex items-center gap-2"><input v-model="office.fit_sheet" type="checkbox" class="accent-blue-600" /> Muatkan semua kolom dalam satu halaman per sheet</label>
          <label class="col-span-2 flex flex-col gap-1">Sheet tertentu (kosong = semua)
            <input v-model="office.sheets" :class="field" placeholder="1, 3-4" />
          </label>
        </fieldset>

        <fieldset class="mb-4 grid grid-cols-2 gap-x-4 gap-y-2">
          <legend class="mb-1 text-xs font-medium text-neutral-500">PowerPoint</legend>
          <label class="flex flex-col gap-1">Slide per halaman
            <select v-model.number="office.slides_per_page" :class="field">
              <option v-for="n in [1, 2, 3, 4, 6, 9]" :key="n" :value="n">{{ n }}</option>
            </select>
          </label>
          <label class="flex items-center gap-2 self-end"><input v-model="office.notes" type="checkbox" class="accent-blue-600" /> Sertakan catatan pembicara</label>
        </fieldset>

        <button class="rounded-md bg-blue-600 px-3 py-1.5 font-medium text-white hover:bg-blue-700" @click="pickAndConvert">Pilih file &amp; konversi…</button>
      </section>

      <section :class="card" aria-labelledby="to-word">
        <h2 id="to-word" class="mb-1 font-semibold">PDF → Word (.docx)</h2>
        <p class="mb-3 text-xs text-neutral-500">Halaman hasil scan otomatis di-OCR sebelum dijadikan dokumen Word.</p>

        <p class="mb-1 text-xs font-medium text-neutral-500">Dokumen</p>
        <p v-if="!pdfDocs.length" class="mb-3 text-xs text-neutral-500">Buka PDF dulu (⌘O).</p>
        <div v-else class="mb-3 flex max-h-32 flex-col gap-1 overflow-y-auto">
          <label v-for="d in pdfDocs" :key="d.id" class="flex items-center gap-2 truncate">
            <input v-model="picked" type="checkbox" :value="d.id" class="accent-blue-600" /> {{ d.name }}
          </label>
        </div>

        <fieldset class="mb-3 flex gap-4">
          <legend class="mb-1 text-xs font-medium text-neutral-500">Mode</legend>
          <label class="flex items-center gap-2"><input v-model="docx.layout" type="radio" :value="true" class="accent-blue-600" /> Pertahankan layout</label>
          <label class="flex items-center gap-2"><input v-model="docx.layout" type="radio" :value="false" class="accent-blue-600" /> Teks mengalir</label>
        </fieldset>
        <div class="mb-4 grid grid-cols-2 gap-x-4 gap-y-2">
          <label class="flex flex-col gap-1">Halaman (kosong = semua)
            <input v-model="docx.pages" :class="field" placeholder="1-5, 8, 12-20" />
          </label>
          <label class="flex flex-col gap-1">OCR
            <select v-model="docx.ocr" :class="field">
              <option value="auto">Otomatis (halaman scan)</option>
              <option value="force">Semua halaman</option>
              <option value="off">Mati</option>
            </select>
          </label>
          <span class="col-span-2 flex items-center gap-4">Bahasa OCR:
            <label class="flex items-center gap-1.5"><input v-model="docx.langs" type="checkbox" value="id" class="accent-blue-600" /> Indonesia</label>
            <label class="flex items-center gap-1.5"><input v-model="docx.langs" type="checkbox" value="en" class="accent-blue-600" /> Inggris</label>
          </span>
        </div>
        <button
          class="rounded-md bg-blue-600 px-3 py-1.5 font-medium text-white hover:bg-blue-700 disabled:opacity-40"
          :disabled="!picked.length && !docs.active"
          @click="toWord"
        >
          Konversi ke Word{{ picked.length > 1 ? ` (${picked.length})` : '' }}
        </button>
      </section>

      <section :class="[card, 'lg:col-span-2']" aria-labelledby="queue">
        <div class="mb-2 flex items-center">
          <h2 id="queue" class="font-semibold">Antrian</h2>
          <button v-if="jobs.jobs.length" class="ml-auto text-xs text-neutral-500 hover:underline" @click="jobs.clearFinished()">Bersihkan yang selesai</button>
        </div>
        <p v-if="!jobs.jobs.length" class="text-xs text-neutral-500">Belum ada konversi.</p>
        <ul class="flex flex-col divide-y divide-black/5 dark:divide-white/5">
          <li v-for="j in jobs.jobs" :key="j.id" class="flex items-center gap-3 py-2">
            <span class="w-14 shrink-0 rounded bg-black/5 px-1.5 py-0.5 text-center text-xs uppercase dark:bg-white/10">{{ j.kind }}</span>
            <div class="min-w-0 flex-1">
              <p class="truncate" :title="j.name">{{ j.name }}</p>
              <div class="mt-1 h-1.5 overflow-hidden rounded-full bg-black/10 dark:bg-white/10" role="progressbar" :aria-valuenow="Math.round(j.progress * 100)" aria-valuemin="0" aria-valuemax="100">
                <div class="h-full rounded-full transition-all" :class="j.state === 'failed' ? 'bg-red-500' : 'bg-blue-600'" :style="{ width: `${Math.max(j.progress, j.state === 'running' ? 0.05 : 0) * 100}%` }" />
              </div>
              <p v-if="j.error" class="mt-1 text-xs text-red-600 dark:text-red-400">{{ j.error }}</p>
            </div>
            <span class="w-20 shrink-0 text-xs text-neutral-500">{{ stateLabel[j.state] }}</span>
            <button v-if="j.state === 'queued' || j.state === 'running'" class="text-xs text-red-600 hover:underline" @click="jobs.cancel(j.id)">Batal</button>
            <template v-else-if="j.result">
              <a v-if="j.result.href" :href="j.result.href" :download="j.result.name" class="text-xs text-blue-600 hover:underline dark:text-blue-400">Unduh</a>
              <span v-else class="max-w-48 truncate text-xs text-neutral-500" :title="j.result.path">{{ j.result.name }}</span>
            </template>
          </li>
        </ul>
      </section>
    </div>
  </div>
</template>
