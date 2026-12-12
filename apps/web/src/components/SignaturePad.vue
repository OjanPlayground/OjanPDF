<script setup lang="ts">
import { onMounted, ref, watch } from 'vue'
import { useLocalStorage } from '@vueuse/core'
import { readAsDataUrl } from '../editor/geometry'

const emit = defineEmits<{ pick: [dataUrl: string]; close: [] }>()
/** Saved on this device only. */
const saved = useLocalStorage<string[]>('ojanpdf.signatures', [])
const mode = ref<'draw' | 'type' | 'upload'>('draw')
const canvas = ref<HTMLCanvasElement | null>(null)
const typed = ref('')
const font = ref('"Snell Roundhand", "Brush Script MT", cursive')
const fonts = ['"Snell Roundhand", "Brush Script MT", cursive', '"Savoye LET", "Brush Script MT", cursive', '"Bradley Hand", "Segoe Print", cursive']
const inkColor = ref('#1e3a8a')
let drawing = false
let empty = true

function ctx() {
  return canvas.value!.getContext('2d')!
}
function clear() {
  const c = canvas.value
  if (!c) return
  ctx().clearRect(0, 0, c.width, c.height)
  empty = true
  if (mode.value === 'type') renderTyped()
}
function point(e: PointerEvent) {
  const r = canvas.value!.getBoundingClientRect()
  return [((e.clientX - r.left) / r.width) * canvas.value!.width, ((e.clientY - r.top) / r.height) * canvas.value!.height]
}
function start(e: PointerEvent) {
  if (mode.value !== 'draw') return
  drawing = true
  canvas.value!.setPointerCapture(e.pointerId)
  const c = ctx()
  const [x, y] = point(e)
  c.strokeStyle = inkColor.value
  c.lineWidth = 5
  c.lineCap = c.lineJoin = 'round'
  c.beginPath()
  c.moveTo(x, y)
}
function draw(e: PointerEvent) {
  if (!drawing) return
  const [x, y] = point(e)
  ctx().lineTo(x, y)
  ctx().stroke()
  empty = false
}
function renderTyped() {
  const c = canvas.value
  if (!c) return
  const g = ctx()
  g.clearRect(0, 0, c.width, c.height)
  if (!typed.value.trim()) return
  g.fillStyle = inkColor.value
  g.font = `96px ${font.value}`
  g.textBaseline = 'middle'
  g.textAlign = 'center'
  g.fillText(typed.value, c.width / 2, c.height / 2, c.width - 40)
  empty = false
}
watch([typed, font, inkColor], () => mode.value === 'type' && renderTyped())
watch(mode, () => clear())
onMounted(clear)

/** Crops transparent margins so the signature sits tightly in its box. */
function cropped(): string {
  const c = canvas.value!
  const { data, width, height } = ctx().getImageData(0, 0, c.width, c.height)
  let [x0, y0, x1, y1] = [width, height, 0, 0]
  for (let y = 0; y < height; y++)
    for (let x = 0; x < width; x++)
      if (data[(y * width + x) * 4 + 3] > 0) {
        x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x); y1 = Math.max(y1, y)
      }
  const out = document.createElement('canvas')
  out.width = Math.max(1, x1 - x0 + 16)
  out.height = Math.max(1, y1 - y0 + 16)
  out.getContext('2d')!.drawImage(c, x0 - 8, y0 - 8, out.width, out.height, 0, 0, out.width, out.height)
  return out.toDataURL('image/png')
}

function use(dataUrl: string, keep: boolean) {
  if (keep && !saved.value.includes(dataUrl)) saved.value = [dataUrl, ...saved.value].slice(0, 6)
  emit('pick', dataUrl)
}
const remember = ref(true)
function done() {
  if (empty) return
  use(cropped(), remember.value)
}
async function upload(e: Event) {
  const file = (e.target as HTMLInputElement).files?.[0]
  if (file) use(await readAsDataUrl(file), remember.value)
}
</script>

<template>
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="dialog" aria-modal="true" aria-labelledby="sig-title" @click.self="emit('close')" @keydown.esc="emit('close')">
    <div class="w-[520px] max-w-full rounded-xl bg-white p-4 text-sm text-neutral-900 shadow-2xl dark:bg-neutral-800 dark:text-neutral-100">
      <div class="mb-3 flex items-center">
        <h2 id="sig-title" class="font-semibold">Tanda tangan</h2>
        <button class="ml-auto rounded px-2 hover:bg-black/5 dark:hover:bg-white/10" aria-label="Tutup" @click="emit('close')">×</button>
      </div>

      <template v-if="saved.length">
        <p class="mb-1 text-xs text-neutral-500">Tersimpan di perangkat ini</p>
        <div class="mb-3 flex flex-wrap gap-2">
          <div v-for="(s, i) in saved" :key="i" class="group relative">
            <button class="h-14 w-28 rounded border border-black/10 bg-white p-1 hover:border-blue-500" :aria-label="`Pakai tanda tangan ${i + 1}`" @click="use(s, false)">
              <img :src="s" alt="" class="size-full object-contain" />
            </button>
            <button class="absolute -right-1.5 -top-1.5 hidden size-5 rounded-full bg-red-600 text-xs text-white group-hover:block" :aria-label="`Hapus tanda tangan ${i + 1}`" @click="saved = saved.filter((_, j) => j !== i)">×</button>
          </div>
        </div>
      </template>

      <div class="mb-2 flex rounded-md bg-black/5 p-0.5 text-xs dark:bg-white/10" role="tablist">
        <button v-for="[m, label] in [['draw', 'Gambar'], ['type', 'Ketik'], ['upload', 'Unggah']] as const" :key="m" role="tab" :aria-selected="mode === m" class="flex-1 rounded px-3 py-1" :class="mode === m && 'bg-white shadow-sm dark:bg-neutral-700'" @click="mode = m">{{ label }}</button>
      </div>

      <div v-show="mode !== 'upload'">
        <input v-if="mode === 'type'" v-model="typed" class="mb-2 w-full rounded border border-black/15 bg-transparent px-2 py-1 dark:border-white/20" placeholder="Ketik nama" aria-label="Nama untuk tanda tangan" />
        <div v-if="mode === 'type'" class="mb-2 flex gap-2">
          <button v-for="f in fonts" :key="f" class="flex-1 truncate rounded border px-2 py-1 text-lg" :class="font === f ? 'border-blue-600' : 'border-black/15 dark:border-white/20'" :style="{ fontFamily: f }" @click="font = f">{{ typed || 'Nama' }}</button>
        </div>
        <canvas
          ref="canvas" width="960" height="300"
          class="h-[150px] w-full touch-none rounded border border-dashed border-black/20 bg-white"
          :class="mode === 'draw' && 'cursor-crosshair'"
          aria-label="Area tanda tangan"
          @pointerdown="start" @pointermove="draw" @pointerup="drawing = false" @pointercancel="drawing = false"
        />
        <div class="mt-2 flex items-center gap-3 text-xs">
          <label class="flex items-center gap-1">Warna <input v-model="inkColor" type="color" class="h-5 w-8" /></label>
          <button class="rounded px-2 py-1 hover:bg-black/5 dark:hover:bg-white/10" @click="clear">Bersihkan</button>
        </div>
      </div>
      <label v-show="mode === 'upload'" class="flex h-[150px] cursor-pointer flex-col items-center justify-center rounded border border-dashed border-black/20 text-neutral-500">
        Pilih gambar tanda tangan (PNG transparan paling bagus)
        <input type="file" accept="image/png,image/jpeg" class="sr-only" @change="upload" />
      </label>

      <div class="mt-3 flex items-center">
        <label class="flex items-center gap-1.5 text-xs"><input v-model="remember" type="checkbox" /> Simpan untuk lain kali</label>
        <button v-if="mode !== 'upload'" class="ml-auto rounded-md bg-blue-600 px-3 py-1.5 font-medium text-white hover:bg-blue-700" @click="done">Pakai</button>
      </div>
    </div>
  </div>
</template>
