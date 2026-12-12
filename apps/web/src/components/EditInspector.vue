<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import { useBackendTransport, type EditOp, type StampSpec } from '../composables/useBackendTransport'
import { useDocuments } from '../stores/documents'
import { useEditor, type Tool } from '../stores/editor'
import { hexToRgb, readAsDataUrl, rgbToHex, stampImage } from '../editor/geometry'
import SignaturePad from './SignaturePad.vue'

const transport = useBackendTransport()
const docs = useDocuments()
const ed = useEditor()

const tools: { id: Tool; label: string; key?: string }[] = [
  { id: 'select', label: 'Pilih / edit', key: 'V' },
  { id: 'highlight', label: 'Sorot', key: 'H' },
  { id: 'underline', label: 'Garis bawah' },
  { id: 'strikeout', label: 'Coret' },
  { id: 'squiggly', label: 'Gelombang' },
  { id: 'note', label: 'Catatan', key: 'N' },
  { id: 'text', label: 'Kotak teks', key: 'T' },
  { id: 'callout', label: 'Callout' },
  { id: 'rect', label: 'Persegi' },
  { id: 'ellipse', label: 'Elips' },
  { id: 'line', label: 'Garis' },
  { id: 'arrow', label: 'Panah' },
  { id: 'ink', label: 'Gambar bebas', key: 'P' },
  { id: 'image', label: 'Gambar' },
  { id: 'stamp', label: 'Stempel' },
  { id: 'signature', label: 'Tanda tangan' },
  { id: 'link', label: 'Tautan' },
  { id: 'redact', label: 'Redaksi', key: 'R' },
]
const colorTools: Tool[] = ['highlight', 'underline', 'strikeout', 'squiggly', 'note', 'text', 'callout', 'rect', 'ellipse', 'line', 'arrow', 'ink', 'stamp']
const strokeTools: Tool[] = ['callout', 'rect', 'ellipse', 'line', 'arrow', 'ink']
const hex = computed({ get: () => rgbToHex(ed.color), set: (v) => (ed.color = hexToRgb(v)) })

// Each tool starts in its usual colour; the user can still change it.
watch(() => ed.tool, (t) => {
  ed.color = t === 'highlight' ? [255, 214, 0] : t === 'note' ? [255, 200, 0] : t === 'text' ? [0, 0, 0] : t === 'ink' ? [37, 99, 235] : [220, 38, 38]
  if (t === 'stamp' || t === 'image' || t === 'signature') ed.stamp = null
  if (t === 'signature') signing.value = true
})

const presets = ['DISETUJUI', 'DITOLAK', 'DRAFT', 'RAHASIA', 'FINAL', 'LUNAS']
const customStamp = ref('')
function pickStamp(text: string) {
  if (text.trim()) ed.stamp = stampImage(text.trim().toUpperCase(), ed.color)
}
async function pickImage(e: Event) {
  const file = (e.target as HTMLInputElement).files?.[0]
  if (file) ed.stamp = await readAsDataUrl(file)
}
const signing = ref(false)
function signed(dataUrl: string) {
  ed.stamp = dataUrl
  ed.tool = 'signature'
  signing.value = false
}

// ---- selected existing object ----
const replacement = ref('')
watch(() => ed.selected, (s) => (replacement.value = s?.text ?? ''))
function replaceText() {
  const s = ed.selected
  if (s && replacement.value !== s.text) ed.add({ op: 'edit_text', page: ed.page, object: s.index, text: replacement.value })
}
function deleteSelected() {
  const s = ed.selected
  if (!s) return
  ed.add({ op: 'delete_object', page: ed.page, object: s.index })
  ed.selected = null
}
async function replaceImage(e: Event) {
  const s = ed.selected
  const file = (e.target as HTMLInputElement).files?.[0]
  if (s && file) ed.add({ op: 'replace_image', page: ed.page, object: s.index, data: await readAsDataUrl(file) })
}

// ---- pending changes ----
const opLabel: Record<EditOp['op'], string> = {
  markup: 'Tanda teks', note: 'Catatan', link: 'Tautan', ink: 'Gambar bebas', shape: 'Bentuk', text: 'Teks', image: 'Gambar',
  edit_text: 'Ubah teks', move_object: 'Pindah objek', delete_object: 'Hapus objek', replace_image: 'Ganti gambar',
  field: 'Isi formulir', redact: 'Redaksi', stamp: 'Stempel halaman', flatten: 'Ratakan',
}
const describe = (op: EditOp) => `${opLabel[op.op]}${'page' in op ? ` · hlm ${op.page + 1}` : ''}`

// ---- document-wide ----
const section = ref<'watermark' | 'header' | 'bates' | 'compress' | 'security' | null>(null)
const wm = reactive({ text: 'RAHASIA', image: null as string | null, size: 60, opacity: 0.25, rotation: 45, color: '#808080', pages: '' })
const hf = reactive({ text: 'Halaman {page} dari {pages}', where: 'bottom_center' as NonNullable<StampSpec['anchor']>, size: 10, pages: '' })
const bates = reactive({ prefix: 'DOC-', start: 1, digits: 6, where: 'bottom_right' as NonNullable<StampSpec['anchor']>, size: 9 })
const compress = ref<'low' | 'medium' | 'high'>('medium')
const security = reactive({ user_password: '', owner_password: '', allow_print: true, allow_copy: true, allow_edit: true })
const pagesOrNull = (s: string) => (s.trim() ? s.trim() : null)

async function wmImage(e: Event) {
  const file = (e.target as HTMLInputElement).files?.[0]
  wm.image = file ? await readAsDataUrl(file) : null
}
const run = (ops: EditOp[]) => ed.apply({ ops })
const applyWatermark = () =>
  run([{ op: 'stamp', text: wm.text, image: wm.image ?? undefined, size: wm.image ? wm.size * 4 : wm.size, opacity: wm.opacity, rotation: wm.rotation, color: hexToRgb(wm.color), anchor: 'center', pages: pagesOrNull(wm.pages) }])
const applyHeader = () =>
  run([{ op: 'stamp', text: hf.text, anchor: hf.where, size: hf.size, opacity: 1, color: [0, 0, 0], margin: 24, pages: pagesOrNull(hf.pages) }])
const applyBates = () =>
  run([{ op: 'stamp', text: `${bates.prefix}{bates}`, anchor: bates.where, size: bates.size, opacity: 1, color: [0, 0, 0], margin: 20, bates_start: bates.start, bates_digits: bates.digits }])
const applyFlatten = () => run([{ op: 'flatten' }])
const applyCompress = () => ed.apply({ compress: compress.value })
async function applyProtect() {
  const r = await ed.apply({ protect: { ...security } })
  if (r && !r.doc) docs.notice = 'PDF terkunci siap disimpan'
}
const kb = (n: number) => (n > 1e6 ? `${(n / 1e6).toFixed(2)} MB` : `${Math.round(n / 1e3)} KB`)
const anchors: [NonNullable<StampSpec['anchor']>, string][] = [
  ['top_left', 'Atas kiri'], ['top_center', 'Atas tengah'], ['top_right', 'Atas kanan'],
  ['bottom_left', 'Bawah kiri'], ['bottom_center', 'Bawah tengah'], ['bottom_right', 'Bawah kanan'],
]
const field = 'w-full rounded border border-black/15 bg-transparent px-2 py-1 dark:border-white/20'
</script>

<template>
  <div class="flex flex-col gap-4 text-xs">
    <section aria-labelledby="tools-h">
      <p id="tools-h" class="mb-2 font-medium text-neutral-500">Alat</p>
      <div class="grid grid-cols-2 gap-1">
        <button
          v-for="t in tools" :key="t.id"
          class="flex items-center rounded px-2 py-1.5 text-left"
          :class="ed.tool === t.id ? 'bg-blue-600 text-white' : 'hover:bg-black/5 dark:hover:bg-white/10'"
          :aria-pressed="ed.tool === t.id"
          @click="ed.tool = t.id"
        >
          {{ t.label }}<kbd v-if="t.key" class="ml-auto opacity-60">{{ t.key }}</kbd>
        </button>
      </div>
    </section>

    <section v-if="colorTools.includes(ed.tool) || strokeTools.includes(ed.tool) || ['text', 'callout'].includes(ed.tool)" class="flex flex-wrap items-center gap-3">
      <label v-if="colorTools.includes(ed.tool)" class="flex items-center gap-1">Warna <input v-model="hex" type="color" class="h-5 w-8" /></label>
      <label v-if="strokeTools.includes(ed.tool)" class="flex items-center gap-1">Tebal <input v-model.number="ed.strokeWidth" type="number" min="0.5" max="20" step="0.5" class="w-14 rounded border border-black/15 bg-transparent px-1 dark:border-white/20" /></label>
      <label v-if="['text', 'callout'].includes(ed.tool)" class="flex items-center gap-1">Ukuran <input v-model.number="ed.fontSize" type="number" min="4" max="96" class="w-14 rounded border border-black/15 bg-transparent px-1 dark:border-white/20" /></label>
    </section>

    <section v-if="ed.tool === 'stamp'" class="flex flex-col gap-2">
      <div class="flex flex-wrap gap-1">
        <button v-for="p in presets" :key="p" class="rounded border border-current px-2 py-0.5 font-bold" :style="{ color: hex }" @click="pickStamp(p)">{{ p }}</button>
      </div>
      <form class="flex gap-1" @submit.prevent="pickStamp(customStamp)">
        <input v-model="customStamp" :class="field" placeholder="Teks stempel sendiri" aria-label="Teks stempel sendiri" />
        <button class="rounded bg-black/5 px-2 dark:bg-white/10">Pakai</button>
      </form>
    </section>
    <label v-if="ed.tool === 'image'" class="cursor-pointer rounded border border-dashed border-black/20 px-2 py-2 text-center text-neutral-500 dark:border-white/20">
      Pilih gambar (PNG/JPG)
      <input type="file" accept="image/png,image/jpeg" class="sr-only" @change="pickImage" />
    </label>
    <button v-if="ed.tool === 'signature'" class="rounded bg-black/5 px-2 py-1.5 dark:bg-white/10" @click="signing = true">Buat / pilih tanda tangan</button>
    <div v-if="['image', 'stamp', 'signature'].includes(ed.tool) && ed.stamp" class="flex items-center gap-2 rounded bg-black/5 p-2 dark:bg-white/10">
      <img :src="ed.stamp" alt="Pratinjau" class="h-10 max-w-24 rounded bg-white object-contain p-0.5" />
      <span class="text-neutral-500">Klik di halaman untuk menempatkan</span>
    </div>
    <p v-if="ed.tool === 'redact'" class="leading-relaxed text-neutral-500">
      Redaksi menghapus teks, gambar dan anotasi di bawah kotak secara permanen saat diterapkan, bukan hanya menutupinya.
    </p>
    <p v-if="['highlight', 'underline', 'strikeout', 'squiggly'].includes(ed.tool)" class="text-neutral-500">Seret di atas teks.</p>

    <section v-if="ed.tool === 'select' && ed.selected" class="flex flex-col gap-2 rounded-lg bg-black/5 p-2 dark:bg-white/10">
      <p class="font-medium">{{ ed.selected.kind === 'text' ? 'Teks terpilih' : 'Gambar terpilih' }}</p>
      <template v-if="ed.selected.kind === 'text'">
        <textarea v-model="replacement" rows="3" :class="field" aria-label="Teks pengganti" />
        <button class="rounded bg-blue-600 px-2 py-1 font-medium text-white hover:bg-blue-700" @click="replaceText">Ganti teks</button>
      </template>
      <label v-else class="cursor-pointer rounded bg-white/70 px-2 py-1 text-center dark:bg-black/20">
        Ganti gambar…
        <input type="file" accept="image/png,image/jpeg" class="sr-only" @change="replaceImage" />
      </label>
      <p class="text-neutral-500">Seret untuk memindah, tarik sudut untuk mengubah ukuran/rotasi.</p>
      <button class="rounded px-2 py-1 text-red-600 hover:bg-red-600/10" @click="deleteSelected">Hapus objek</button>
    </section>
    <p v-else-if="ed.tool === 'select'" class="text-neutral-500">Klik teks atau gambar di halaman untuk mengedit, memindah atau menghapusnya. Isian formulir bisa langsung diketik.</p>

    <section class="flex flex-col gap-2" aria-labelledby="changes-h">
      <div class="flex items-center gap-1">
        <p id="changes-h" class="font-medium text-neutral-500">Perubahan</p>
        <button class="ml-auto rounded px-2 py-0.5 hover:bg-black/5 disabled:opacity-40 dark:hover:bg-white/10" :disabled="!ed.past.length" aria-label="Urungkan" title="Urungkan (⌘Z)" @click="ed.undo">↶</button>
        <button class="rounded px-2 py-0.5 hover:bg-black/5 disabled:opacity-40 dark:hover:bg-white/10" :disabled="!ed.future.length" aria-label="Ulangi" title="Ulangi (⇧⌘Z)" @click="ed.redo">↷</button>
      </div>
      <p v-if="!ed.ops.length" class="text-neutral-500">Belum ada perubahan.</p>
      <ul v-else class="max-h-40 overflow-y-auto">
        <li v-for="(op, i) in ed.ops" :key="i" class="group flex items-center rounded px-1 hover:bg-black/5 dark:hover:bg-white/10">
          <button class="min-w-0 flex-1 truncate py-0.5 text-left" @click="'page' in op && (ed.page = op.page)">{{ describe(op) }}</button>
          <button class="px-1 opacity-50 hover:opacity-100" :aria-label="`Buang ${describe(op)}`" @click="ed.removeAt(i)">×</button>
        </li>
      </ul>
      <div class="flex gap-2">
        <button class="flex-1 rounded-md bg-black/5 px-2 py-1.5 font-medium disabled:opacity-40 dark:bg-white/10" :disabled="!ed.dirty || docs.loading > 0" @click="ed.apply()">Terapkan</button>
        <button class="flex-1 rounded-md bg-blue-600 px-2 py-1.5 font-medium text-white hover:bg-blue-700 disabled:opacity-40" :disabled="docs.loading > 0" @click="ed.save">{{ transport.mode === 'local' ? 'Simpan…' : 'Unduh' }}</button>
      </div>
    </section>

    <section class="flex flex-col gap-1" aria-labelledby="doc-h">
      <p id="doc-h" class="mb-1 font-medium text-neutral-500">Dokumen</p>
      <details v-for="[id, label] in ([['watermark', 'Watermark'], ['header', 'Header & footer'], ['bates', 'Nomor Bates'], ['compress', 'Kompres & ratakan'], ['security', 'Keamanan']] as const)" :key="id" :open="section === id" class="rounded-lg border border-black/10 dark:border-white/10" @toggle="($event.target as HTMLDetailsElement).open && (section = id)">
        <summary class="cursor-pointer px-2 py-1.5 font-medium">{{ label }}</summary>
        <div class="flex flex-col gap-2 px-2 pb-2">
          <template v-if="id === 'watermark'">
            <input v-model="wm.text" :class="field" placeholder="Teks watermark" aria-label="Teks watermark" :disabled="!!wm.image" />
            <label class="text-neutral-500">atau gambar <input type="file" accept="image/png,image/jpeg" class="block w-full text-xs" @change="wmImage" /></label>
            <div class="grid grid-cols-2 gap-2">
              <label>Ukuran <input v-model.number="wm.size" type="number" min="6" :class="field" /></label>
              <label>Rotasi° <input v-model.number="wm.rotation" type="number" :class="field" /></label>
              <label>Opasitas <input v-model.number="wm.opacity" type="range" min="0.05" max="1" step="0.05" class="w-full" /></label>
              <label>Warna <input v-model="wm.color" type="color" class="block h-6 w-full" /></label>
            </div>
            <input v-model="wm.pages" :class="field" placeholder="Halaman (kosong = semua), mis. 1-3, 5" aria-label="Halaman watermark" />
            <button class="rounded bg-blue-600 px-2 py-1 font-medium text-white hover:bg-blue-700" @click="applyWatermark">Pasang watermark</button>
          </template>
          <template v-else-if="id === 'header'">
            <input v-model="hf.text" :class="field" aria-label="Teks header atau footer" />
            <p class="text-neutral-500">Token: {page}, {pages}, {date}</p>
            <div class="grid grid-cols-2 gap-2">
              <label>Posisi <select v-model="hf.where" :class="field"><option v-for="[a, l] in anchors" :key="a" :value="a">{{ l }}</option></select></label>
              <label>Ukuran <input v-model.number="hf.size" type="number" min="4" :class="field" /></label>
            </div>
            <input v-model="hf.pages" :class="field" placeholder="Halaman (kosong = semua)" aria-label="Halaman header" />
            <button class="rounded bg-blue-600 px-2 py-1 font-medium text-white hover:bg-blue-700" @click="applyHeader">Pasang</button>
          </template>
          <template v-else-if="id === 'bates'">
            <div class="grid grid-cols-3 gap-2">
              <label>Awalan <input v-model="bates.prefix" :class="field" /></label>
              <label>Mulai <input v-model.number="bates.start" type="number" min="0" :class="field" /></label>
              <label>Digit <input v-model.number="bates.digits" type="number" min="1" max="12" :class="field" /></label>
            </div>
            <label>Posisi <select v-model="bates.where" :class="field"><option v-for="[a, l] in anchors" :key="a" :value="a">{{ l }}</option></select></label>
            <p class="text-neutral-500">Contoh: {{ bates.prefix }}{{ String(bates.start).padStart(bates.digits, '0') }}</p>
            <button class="rounded bg-blue-600 px-2 py-1 font-medium text-white hover:bg-blue-700" @click="applyBates">Beri nomor</button>
          </template>
          <template v-else-if="id === 'compress'">
            <label>Tingkat
              <select v-model="compress" :class="field">
                <option value="low">Ringan (kualitas tinggi)</option>
                <option value="medium">Sedang</option>
                <option value="high">Kuat (file terkecil)</option>
              </select>
            </label>
            <button class="rounded bg-blue-600 px-2 py-1 font-medium text-white hover:bg-blue-700" @click="applyCompress">Kompres</button>
            <p v-if="ed.lastResult" class="rounded bg-black/5 p-2 dark:bg-white/10">
              Sebelum {{ kb(ed.lastResult.sizeBefore) }} → sesudah {{ kb(ed.lastResult.sizeAfter) }}
              <b>({{ ed.lastResult.sizeAfter <= ed.lastResult.sizeBefore ? '−' : '+' }}{{ Math.abs(Math.round((1 - ed.lastResult.sizeAfter / ed.lastResult.sizeBefore) * 100)) }}%)</b>.
              Tidak puas? Urungkan (⌘Z).
            </p>
            <hr class="border-black/10 dark:border-white/10" />
            <p class="text-neutral-500">Ratakan membakar anotasi dan isian formulir ke halaman sehingga tidak bisa diubah lagi.</p>
            <button class="rounded bg-black/5 px-2 py-1 font-medium dark:bg-white/10" @click="applyFlatten">Ratakan</button>
          </template>
          <template v-else>
            <label>Kata sandi buka <input v-model="security.user_password" type="password" autocomplete="new-password" :class="field" /></label>
            <label>Kata sandi pemilik (opsional) <input v-model="security.owner_password" type="password" autocomplete="new-password" :class="field" /></label>
            <label class="flex items-center gap-1.5"><input v-model="security.allow_print" type="checkbox" /> Izinkan cetak</label>
            <label class="flex items-center gap-1.5"><input v-model="security.allow_copy" type="checkbox" /> Izinkan salin teks</label>
            <label class="flex items-center gap-1.5"><input v-model="security.allow_edit" type="checkbox" /> Izinkan edit &amp; isi formulir</label>
            <p class="text-neutral-500">Enkripsi AES-256. Kata sandi tidak bisa dipulihkan.</p>
            <button class="rounded bg-blue-600 px-2 py-1 font-medium text-white hover:bg-blue-700 disabled:opacity-40" :disabled="!security.user_password && security.allow_print && security.allow_copy && security.allow_edit" @click="applyProtect">Kunci PDF</button>
            <div v-if="ed.protectedFile" class="flex items-center gap-2 rounded bg-emerald-600/10 p-2">
              <span class="min-w-0 flex-1">PDF terkunci siap.</span>
              <button class="rounded bg-emerald-600 px-2 py-1 font-medium text-white" @click="transport.save(ed.protectedFile!)">{{ transport.mode === 'local' ? 'Simpan…' : 'Unduh' }}</button>
            </div>
          </template>
        </div>
      </details>
    </section>

    <!-- The inspector's backdrop-blur would trap a fixed modal inside it. -->
    <Teleport to="body"><SignaturePad v-if="signing" @pick="signed" @close="signing = false" /></Teleport>
  </div>
</template>
