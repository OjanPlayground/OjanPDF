<script setup lang="ts">
import { computed, nextTick, reactive, ref, watch } from 'vue'
import { onKeyStroke, useElementSize } from '@vueuse/core'
import { useBackendTransport, type DocHandle, type EditOp, type Rect } from '../composables/useBackendTransport'
import { useDocuments } from '../stores/documents'
import { useEditor } from '../stores/editor'
import { css, imageSize, intersects, pageMapper, type ViewRect } from '../editor/geometry'

const props = defineProps<{ doc: DocHandle }>()
const transport = useBackendTransport()
const docs = useDocuments()
const ed = useEditor()

const scroller = ref<HTMLElement | null>(null)
const { width: boxWidth } = useElementSize(scroller)
const zoom = ref(1)
const size = computed(() => props.doc.info.pages[ed.page] ?? props.doc.info.pages[0])
const scale = computed(() => (Math.max(boxWidth.value - 48, 200) / size.value.width) * zoom.value)
const map = computed(() => pageMapper(size.value, scale.value))
const imgUrl = computed(() => transport.pageUrl(props.doc, ed.page, Math.min(4000, Math.round(map.value.width * devicePixelRatio))))

// Objects/fields of the page as loaded; reloaded when the document version or page changes.
watch(
  () => [props.doc.id, ed.page] as const,
  async ([, page]) => {
    ed.objects = null
    ed.selected = null
    ed.objects = await docs.busy(() => transport.pageObjects(props.doc, page))
  },
  { immediate: true },
)
watch(() => props.doc.info.page_count, (n) => { if (ed.page >= n) ed.page = n - 1 })

const pageOps = computed(() => ed.ops.map((op, i) => ({ op, i })).filter(({ op }) => 'page' in op && op.page === ed.page))

/** Pending changes to existing objects, merged per object index. */
const objectOps = computed(() => {
  const m = new Map<number, { deleted?: boolean; text?: string; rect?: Rect; image?: string }>()
  for (const { op } of pageOps.value) {
    if (!('object' in op)) continue
    const st = m.get(op.object) ?? {}
    if (op.op === 'delete_object') st.deleted = true
    else if (op.op === 'edit_text') st.text = op.text
    else if (op.op === 'move_object') st.rect = op.rect
    else if (op.op === 'replace_image') st.image = op.data
    m.set(op.object, st)
  }
  return m
})

// ---- images used by pending image ops ----
const images = reactive(new Map<string, HTMLImageElement>())
function imageFor(src: string) {
  let img = images.get(src)
  if (!img) {
    img = new Image()
    img.onload = () => images.set(src, img!) // re-set to trigger a redraw once loaded
    img.src = src.startsWith('data:') ? src : `data:image/png;base64,${src}`
    images.set(src, img)
  }
  return img
}

// ---- pointer interaction ----
type Drag = { x0: number; y0: number; x1: number; y1: number; points: number[] }
const drag = ref<Drag | null>(null)
const dragTools = ['highlight', 'underline', 'strikeout', 'squiggly', 'rect', 'ellipse', 'line', 'arrow', 'ink', 'link', 'redact', 'callout']

function pos(e: { target: { getStage(): { getPointerPosition(): { x: number; y: number } | null } | null } }) {
  const p = e.target.getStage()?.getPointerPosition()
  return p ? { x: p.x, y: p.y } : null
}

function down(e: Parameters<typeof pos>[0] & { evt: PointerEvent }) {
  const p = pos(e)
  if (!p || popover.value) return
  if (ed.tool === 'select') {
    if ((e.target as unknown) === e.target.getStage()) ed.selected = null
    return
  }
  if (dragTools.includes(ed.tool)) drag.value = { x0: p.x, y0: p.y, x1: p.x, y1: p.y, points: [p.x, p.y] }
}
function move(e: Parameters<typeof pos>[0]) {
  const p = pos(e)
  if (!p || !drag.value) return
  drag.value.x1 = p.x
  drag.value.y1 = p.y
  if (ed.tool === 'ink') drag.value.points.push(p.x, p.y)
}
async function up(e: Parameters<typeof pos>[0]) {
  const p = pos(e)
  const d = drag.value
  drag.value = null
  if (!p) return
  const m = map.value
  if (!d) return click(p.x, p.y)
  const view: ViewRect = { x: Math.min(d.x0, d.x1), y: Math.min(d.y0, d.y1), width: Math.abs(d.x1 - d.x0), height: Math.abs(d.y1 - d.y0) }
  const tiny = view.width < 4 && view.height < 4
  const page = ed.page
  const rect = m.rectToPdf(view)
  switch (ed.tool) {
    case 'highlight': case 'underline': case 'strikeout': case 'squiggly': {
      // Snap to the text lines under the drag, clipped to its horizontal extent.
      const rects = (ed.objects?.segments ?? [])
        .filter((s) => intersects(s.rect, rect))
        .map((s) => {
          const x = Math.max(s.rect.x, rect.x)
          const x2 = Math.min(s.rect.x + s.rect.w, rect.x + rect.w)
          return { x, y: s.rect.y, w: x2 - x, h: s.rect.h }
        })
        .filter((r) => r.w > 1)
      if (!rects.length) return void (docs.notice = 'Seret di atas teks untuk menandai')
      return ed.add({ op: 'markup', page, kind: ed.tool, rects, color: ed.color })
    }
    case 'rect': case 'ellipse':
      if (!tiny) ed.add({ op: 'shape', page, kind: ed.tool, rect, stroke: ed.color, fill: null, width: ed.strokeWidth })
      return
    case 'line': case 'arrow': {
      if (tiny) return
      const [ax, ay] = m.toPdf(d.x0, d.y0)
      const [bx, by] = m.toPdf(d.x1, d.y1)
      return ed.add({ op: 'shape', page, kind: ed.tool, rect: { x: ax, y: ay, w: bx - ax, h: by - ay }, stroke: ed.color, width: ed.strokeWidth })
    }
    case 'ink': {
      const pts: [number, number][] = []
      for (let i = 0; i < d.points.length; i += 2) pts.push(m.toPdf(d.points[i], d.points[i + 1]))
      return ed.add({ op: 'ink', page, strokes: [pts], color: ed.color, width: ed.strokeWidth })
    }
    case 'redact':
      if (!tiny) ed.add({ op: 'redact', page, rect })
      return
    case 'link':
      if (!tiny) openPopover(view.x, view.y + view.height + 4, 'link', { rect })
      return
    case 'callout':
      if (!tiny) openPopover(d.x1, d.y1, 'callout', { from: m.toPdf(d.x0, d.y0), to: m.toPdf(d.x1, d.y1) })
      return
  }
}

async function click(x: number, y: number) {
  const m = map.value
  const [px, py] = m.toPdf(x, y)
  const page = ed.page
  switch (ed.tool) {
    case 'note': return openPopover(x, y, 'note', { x: px, y: py })
    case 'text': return openPopover(x, y, 'text', { x: px, y: py })
    case 'image': case 'stamp': case 'signature': {
      if (!ed.stamp) return void (docs.notice = 'Pilih gambar, stempel atau tanda tangan dulu di panel kanan')
      const natural = await imageSize(ed.stamp)
      const w = ed.tool === 'image' ? Math.min(240, natural.width) : ed.tool === 'stamp' ? 160 : 150
      const h = (w * natural.height) / natural.width
      // Click is the image's centre.
      return ed.add({ op: 'image', page, rect: { x: px - w / 2, y: py - h / 2, w, h }, data: ed.stamp })
    }
  }
}

// ---- popover for text input (notes, text boxes, callouts, links) ----
type PopoverKind = 'note' | 'text' | 'callout' | 'link'
const popover = ref<{ x: number; y: number; kind: PopoverKind; data: Record<string, unknown>; text: string } | null>(null)
const popoverInput = ref<HTMLTextAreaElement | HTMLInputElement | null>(null)
function openPopover(x: number, y: number, kind: PopoverKind, data: Record<string, unknown>) {
  popover.value = { x, y, kind, data, text: '' }
  nextTick(() => popoverInput.value?.focus())
}
function confirmPopover() {
  const p = popover.value
  popover.value = null
  if (!p || !p.text.trim()) return
  const page = ed.page
  const d = p.data
  if (p.kind === 'note') ed.add({ op: 'note', page, x: d.x as number, y: d.y as number, text: p.text, color: ed.color })
  else if (p.kind === 'text') ed.add({ op: 'text', page, x: d.x as number, y: d.y as number, text: p.text, size: ed.fontSize, color: ed.color })
  else if (p.kind === 'link') {
    const n = Number(p.text.trim())
    const target = Number.isInteger(n) && n >= 1 && n <= props.doc.info.page_count ? { target_page: n - 1 } : { url: /^[a-z]+:/i.test(p.text.trim()) ? p.text.trim() : `https://${p.text.trim()}` }
    ed.add({ op: 'link', page, rect: d.rect as Rect, ...target })
  } else {
    // Callout: arrow from the box to the point, plus a bordered text box.
    const [fx, fy] = d.from as [number, number]
    const [tx, ty] = d.to as [number, number]
    const lines = p.text.split('\n')
    const w = Math.max(...lines.map((l) => l.length)) * ed.fontSize * 0.55 + 8
    const h = lines.length * ed.fontSize * 1.2 + 8
    ed.add(
      { op: 'shape', page, kind: 'arrow', rect: { x: tx, y: ty, w: fx - tx, h: fy - ty }, stroke: ed.color, width: ed.strokeWidth },
      { op: 'shape', page, kind: 'rect', rect: { x: tx, y: ty - h, w, h }, stroke: ed.color, fill: [255, 255, 255], width: ed.strokeWidth },
      { op: 'text', page, x: tx + 4, y: ty - 4, text: p.text, size: ed.fontSize, color: [0, 0, 0] },
    )
  }
}

// ---- existing objects (select tool) ----
const transformer = ref<{ getNode(): { nodes(n: unknown[]): void; getLayer(): { batchDraw(): void } | null } } | null>(null)
const proxies = ref<Record<number, { getNode(): unknown }>>({})
watch(() => ed.selected, async (sel) => {
  await nextTick()
  const t = transformer.value?.getNode()
  if (!t) return
  t.nodes(sel && proxies.value[sel.index] ? [proxies.value[sel.index].getNode()] : [])
  t.getLayer()?.batchDraw()
})
function objectView(index: number, rect: Rect) {
  return map.value.rectToView(objectOps.value.get(index)?.rect ?? rect)
}
function moved(index: number, e: { target: { x(): number; y(): number; width(): number; height(): number; scaleX(): number; scaleY(): number; rotation(): number; scaleX(v: number): void; scaleY(v: number): void; rotation(v: number): void } }) {
  const n = e.target
  const view = { x: n.x(), y: n.y(), width: n.width() * n.scaleX(), height: n.height() * n.scaleY() }
  const rotation = n.rotation()
  n.scaleX(1)
  n.scaleY(1)
  n.rotation(0)
  const rect = map.value.rectToPdf(view)
  ed.add({ op: 'move_object', page: ed.page, object: index, rect, rotation: Math.round(rotation) })
}

// ---- form fields (HTML inputs over the page) ----
function fieldValue(annotation: number, fallback: string | boolean | null) {
  for (const { op } of pageOps.value) if (op.op === 'field' && op.annotation === annotation) return op.value
  return fallback
}
const fieldStyle = (r: Rect) => {
  const v = map.value.rectToView(r)
  return { left: `${v.x}px`, top: `${v.y}px`, width: `${v.width}px`, height: `${v.height}px`, fontSize: `${Math.max(9, Math.min(v.height * 0.6, 14 * scale.value))}px` }
}

onKeyStroke(['Delete', 'Backspace'], (e) => {
  if ((e.target as Element)?.closest?.('input, textarea, select') || !ed.selected) return
  e.preventDefault()
  ed.add({ op: 'delete_object', page: ed.page, object: ed.selected.index })
  ed.selected = null
})
onKeyStroke('Escape', () => {
  popover.value = null
  drag.value = null
  ed.selected = null
})

// ---- preview shapes for pending ops ----
const v = (x: number, y: number) => map.value.toView(x, y)
function opShapes(op: EditOp) {
  const m = map.value
  const s = scale.value
  switch (op.op) {
    case 'markup':
      return op.rects.map((r) => {
        const b = m.rectToView(r)
        if (op.kind === 'highlight') return { type: 'v-rect', config: { ...b, fill: css(op.color, 0.4) } }
        const y = op.kind === 'strikeout' ? b.y + b.height * 0.55 : b.y + b.height - 1
        return { type: 'v-line', config: { points: [b.x, y, b.x + b.width, y], stroke: css(op.color), strokeWidth: 1.5, dash: op.kind === 'squiggly' ? [3, 2] : undefined } }
      })
    case 'note': {
      const [x, y] = v(op.x, op.y)
      return [{ type: 'v-rect', config: { x, y, width: 20 * s, height: 20 * s, fill: css(op.color), stroke: '#555', strokeWidth: 1, cornerRadius: 2 } }]
    }
    case 'link':
      return [{ type: 'v-rect', config: { ...m.rectToView(op.rect), stroke: '#2563eb', dash: [4, 3], strokeWidth: 1 } }]
    case 'ink':
      return op.strokes.map((st) => ({ type: 'v-line', config: { points: st.flatMap(([x, y]) => v(x, y)), stroke: css(op.color, op.opacity ?? 1), strokeWidth: op.width * s, lineCap: 'round', lineJoin: 'round' } }))
    case 'shape': {
      const base = { stroke: css(op.stroke), strokeWidth: op.width * s, fill: op.fill ? css(op.fill) : undefined }
      if (op.kind === 'line' || op.kind === 'arrow') {
        const pts = [...v(op.rect.x, op.rect.y), ...v(op.rect.x + op.rect.w, op.rect.y + op.rect.h)]
        return [{ type: op.kind === 'arrow' ? 'v-arrow' : 'v-line', config: { ...base, points: pts, fill: css(op.stroke), pointerLength: Math.max(8, op.width * 4) * s, pointerWidth: Math.max(8, op.width * 4) * s } }]
      }
      const b = m.rectToView(op.rect)
      return [op.kind === 'rect'
        ? { type: 'v-rect', config: { ...b, ...base } }
        : { type: 'v-ellipse', config: { x: b.x + b.width / 2, y: b.y + b.height / 2, radiusX: b.width / 2, radiusY: b.height / 2, ...base } }]
    }
    case 'text': {
      const [x, y] = v(op.x, op.y)
      const family = op.font === 'times' ? 'Times New Roman, serif' : op.font === 'courier' ? 'Courier New, monospace' : 'Helvetica, Arial, sans-serif'
      return [{ type: 'v-text', config: { x, y, text: op.text, fontSize: op.size * s, lineHeight: 1.2, fill: css(op.color), fontFamily: family, fontStyle: op.bold ? 'bold' : 'normal' } }]
    }
    case 'image':
      return [{ type: 'v-image', config: { ...m.rectToView(op.rect), image: imageFor(op.data) } }]
    case 'redact':
      return [{ type: 'v-rect', config: { ...m.rectToView(op.rect), fill: 'rgba(0,0,0,0.85)', stroke: '#dc2626', strokeWidth: 1.5 } }]
    default:
      return []
  }
}
const previews = computed(() => pageOps.value.flatMap(({ op, i }) => opShapes(op).map((sh, j) => ({ ...sh, key: `${i}-${j}` }))))

const dragPreview = computed(() => {
  const d = drag.value
  if (!d) return null
  if (ed.tool === 'ink') return { type: 'v-line', config: { points: d.points, stroke: css(ed.color), strokeWidth: ed.strokeWidth * scale.value, lineCap: 'round', lineJoin: 'round' } }
  if (ed.tool === 'line' || ed.tool === 'arrow' || ed.tool === 'callout') return { type: ed.tool === 'line' ? 'v-line' : 'v-arrow', config: { points: [d.x0, d.y0, d.x1, d.y1], stroke: css(ed.color), fill: css(ed.color), strokeWidth: ed.strokeWidth * scale.value } }
  const r = { x: Math.min(d.x0, d.x1), y: Math.min(d.y0, d.y1), width: Math.abs(d.x1 - d.x0), height: Math.abs(d.y1 - d.y0) }
  if (ed.tool === 'ellipse') return { type: 'v-ellipse', config: { x: r.x + r.width / 2, y: r.y + r.height / 2, radiusX: r.width / 2, radiusY: r.height / 2, stroke: css(ed.color), strokeWidth: ed.strokeWidth * scale.value } }
  if (ed.tool === 'redact') return { type: 'v-rect', config: { ...r, fill: 'rgba(0,0,0,0.6)' } }
  if (ed.tool === 'rect') return { type: 'v-rect', config: { ...r, stroke: css(ed.color), strokeWidth: ed.strokeWidth * scale.value } }
  return { type: 'v-rect', config: { ...r, fill: 'rgba(37,99,235,0.12)', stroke: '#2563eb', dash: [4, 3], strokeWidth: 1 } }
})

const cursor = computed(() => (ed.tool === 'select' ? 'default' : ['note', 'text', 'image', 'stamp', 'signature'].includes(ed.tool) ? 'copy' : 'crosshair'))
</script>

<template>
  <div class="flex h-full flex-col">
    <div class="flex shrink-0 items-center gap-2 border-b border-black/10 bg-white/70 px-3 py-1.5 text-xs dark:border-white/10 dark:bg-neutral-800/70">
      <button class="rounded px-2 py-1 hover:bg-black/5 disabled:opacity-40 dark:hover:bg-white/10" :disabled="ed.page <= 0" aria-label="Halaman sebelumnya" @click="ed.page--">‹</button>
      <span>Halaman
        <input
          class="w-10 rounded border border-black/15 bg-transparent px-1 text-center dark:border-white/20"
          type="number" min="1" :max="doc.info.page_count" :value="ed.page + 1"
          aria-label="Nomor halaman"
          @change="ed.page = Math.min(doc.info.page_count, Math.max(1, Number(($event.target as HTMLInputElement).value))) - 1"
        /> / {{ doc.info.page_count }}</span>
      <button class="rounded px-2 py-1 hover:bg-black/5 disabled:opacity-40 dark:hover:bg-white/10" :disabled="ed.page >= doc.info.page_count - 1" aria-label="Halaman berikutnya" @click="ed.page++">›</button>
      <span class="mx-2 h-4 w-px bg-black/10 dark:bg-white/10" />
      <button class="rounded px-2 py-1 hover:bg-black/5 dark:hover:bg-white/10" aria-label="Perkecil" @click="zoom = Math.max(0.25, zoom - 0.25)">−</button>
      <span class="w-10 text-center tabular-nums">{{ Math.round(zoom * 100) }}%</span>
      <button class="rounded px-2 py-1 hover:bg-black/5 dark:hover:bg-white/10" aria-label="Perbesar" @click="zoom = Math.min(4, zoom + 0.25)">+</button>
      <span v-if="ed.dirty" class="ml-auto text-amber-700 dark:text-amber-300">{{ ed.ops.length }} perubahan belum diterapkan</span>
    </div>

    <div ref="scroller" class="min-h-0 flex-1 overflow-auto p-6">
      <div class="relative mx-auto bg-white shadow-md" :style="{ width: `${map.width}px`, height: `${map.height}px` }">
        <img :src="imgUrl" alt="" class="pointer-events-none absolute inset-0 size-full select-none" draggable="false" />
        <v-stage
          :config="{ width: map.width, height: map.height }"
          :style="{ cursor, position: 'absolute', inset: 0 }"
          @pointerdown="down"
          @pointermove="move"
          @pointerup="up"
        >
          <v-layer>
            <!-- Existing objects: changes show here; the select tool can pick them. -->
            <template v-for="o in ed.objects?.objects ?? []" :key="`o${o.index}`">
              <template v-if="objectOps.get(o.index)">
                <!-- Blank out the original, then draw what it will become. -->
                <v-rect :config="{ ...map.rectToView(o.rect), fill: objectOps.get(o.index)!.deleted ? 'rgba(255,255,255,0.85)' : 'white', stroke: objectOps.get(o.index)!.deleted ? '#dc2626' : undefined, dash: [3, 3], strokeWidth: 1, listening: false }" />
                <template v-if="!objectOps.get(o.index)!.deleted">
                  <v-text v-if="o.kind === 'text'" :config="{ ...objectView(o.index, o.rect), text: objectOps.get(o.index)!.text ?? o.text, fontSize: (o.font_size ?? 12) * scale, fill: o.color ? css(o.color) : 'black', fontFamily: 'Helvetica, Arial, sans-serif', wrap: 'none', listening: false }" />
                  <v-image v-else :config="{ ...objectView(o.index, o.rect), image: imageFor(objectOps.get(o.index)!.image ?? ''), listening: false, visible: !!objectOps.get(o.index)!.image }" />
                  <v-rect v-if="o.kind === 'image' && !objectOps.get(o.index)!.image" :config="{ ...objectView(o.index, o.rect), stroke: '#2563eb', dash: [4, 3], strokeWidth: 1, listening: false }" />
                </template>
              </template>
              <v-rect
                v-if="ed.tool === 'select' && !objectOps.get(o.index)?.deleted"
                :ref="(c: unknown) => { if (c) proxies[o.index] = c as { getNode(): unknown } }"
                :config="{ ...objectView(o.index, o.rect), stroke: ed.selected?.index === o.index ? '#2563eb' : 'rgba(37,99,235,0.35)', strokeWidth: 1, dash: ed.selected?.index === o.index ? undefined : [2, 2], fill: 'rgba(0,0,0,0.001)', draggable: ed.selected?.index === o.index }"
                @pointerdown="ed.selected = o"
                @dragend="moved(o.index, $event)"
                @transformend="moved(o.index, $event)"
              />
            </template>
            <component :is="p.type" v-for="p in previews" :key="p.key" :config="{ ...p.config, listening: false }" />
            <component :is="dragPreview.type" v-if="dragPreview" :config="{ ...dragPreview.config, listening: false }" />
            <v-transformer ref="transformer" :config="{ rotateEnabled: true, keepRatio: false, ignoreStroke: true }" />
          </v-layer>
        </v-stage>

        <!-- AcroForm fields -->
        <template v-for="f in ed.objects?.fields ?? []" :key="`f${f.annotation}`">
          <input
            v-if="f.kind === 'text'"
            class="absolute rounded-sm border border-blue-400/60 bg-blue-50/70 px-1 text-black focus:outline-2 focus:outline-blue-600"
            :style="fieldStyle(f.rect)"
            :aria-label="f.name"
            :value="fieldValue(f.annotation, f.value ?? '') as string"
            @change="ed.setField(ed.page, f.annotation, ($event.target as HTMLInputElement).value)"
          />
          <input
            v-else-if="f.kind === 'checkbox' || f.kind === 'radio'"
            :type="f.kind"
            class="absolute accent-blue-600"
            :style="fieldStyle(f.rect)"
            :aria-label="f.name"
            :checked="fieldValue(f.annotation, f.checked ?? false) as boolean"
            @change="ed.setField(ed.page, f.annotation, ($event.target as HTMLInputElement).checked)"
          />
          <select
            v-else
            class="absolute rounded-sm border border-blue-400/60 bg-blue-50/70 text-black"
            :style="fieldStyle(f.rect)"
            :aria-label="f.name"
            :value="fieldValue(f.annotation, f.value ?? '') as string"
            @change="ed.setField(ed.page, f.annotation, ($event.target as HTMLSelectElement).value)"
          >
            <option v-for="o in f.options" :key="o" :value="o">{{ o }}</option>
          </select>
        </template>

        <form
          v-if="popover"
          class="absolute z-10 flex w-64 flex-col gap-2 rounded-lg border border-black/10 bg-white p-2 text-xs text-black shadow-lg"
          :style="{ left: `${Math.min(popover.x, map.width - 260)}px`, top: `${popover.y}px` }"
          @submit.prevent="confirmPopover"
        >
          <label class="font-medium" :for="'pop-input'">{{ { note: 'Isi catatan', text: 'Teks', callout: 'Teks callout', link: 'URL atau nomor halaman' }[popover.kind] }}</label>
          <input v-if="popover.kind === 'link'" id="pop-input" ref="popoverInput" v-model="popover.text" class="rounded border border-black/20 px-2 py-1" placeholder="https://… atau 3" />
          <textarea v-else id="pop-input" ref="popoverInput" v-model="popover.text" rows="3" class="rounded border border-black/20 px-2 py-1" @keydown.meta.enter="confirmPopover" @keydown.ctrl.enter="confirmPopover" />
          <div class="flex justify-end gap-2">
            <button type="button" class="rounded px-2 py-1 hover:bg-black/5" @click="popover = null">Batal</button>
            <button type="submit" class="rounded bg-blue-600 px-2 py-1 font-medium text-white hover:bg-blue-700">Tambah</button>
          </div>
        </form>
      </div>
    </div>
  </div>
</template>
