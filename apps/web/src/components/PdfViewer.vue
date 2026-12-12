<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { onKeyStroke, useDevicePixelRatio } from '@vueuse/core'
import { useVirtualizer } from '@tanstack/vue-virtual'
import { useBackendTransport, type DocHandle } from '../composables/useBackendTransport'

const props = defineProps<{ doc: DocHandle }>()
const transport = useBackendTransport()
const { pixelRatio } = useDevicePixelRatio()

const BASE_WIDTH = 820 // CSS px at 100%
const GAP = 20
const scroller = ref<HTMLElement | null>(null)
const zoom = ref(1)

const pageWidth = computed(() => BASE_WIDTH * zoom.value)
const pageHeights = computed(() => props.doc.info.pages.map((p) => (pageWidth.value * p.height) / p.width))
// Bucketed so small zoom steps reuse cached renders.
const renderWidth = computed(() => Math.min(4000, Math.ceil((pageWidth.value * pixelRatio.value) / 256) * 256))

const virtualizer = useVirtualizer(computed(() => ({
  count: props.doc.info.page_count,
  getScrollElement: () => scroller.value,
  estimateSize: (i: number) => pageHeights.value[i] + GAP,
  overscan: 2,
})))
watch(pageWidth, () => virtualizer.value.measure())

const setZoom = (z: number) => { zoom.value = Math.min(4, Math.max(0.25, z)) }
onKeyStroke(['=', '+', '-', '0'], (e) => {
  if (!(e.metaKey || e.ctrlKey)) return
  e.preventDefault()
  setZoom(e.key === '0' ? 1 : e.key === '-' ? zoom.value / 1.2 : zoom.value * 1.2)
})
// Trackpad pinch arrives as ctrl+wheel.
function onWheel(e: WheelEvent) {
  if (!e.ctrlKey) return
  e.preventDefault()
  setZoom(zoom.value * Math.exp(-e.deltaY * 0.01))
}
</script>

<template>
  <div class="relative h-full">
    <div ref="scroller" class="h-full overflow-auto" @wheel="onWheel">
      <div class="relative" :style="{ height: `${virtualizer.getTotalSize()}px`, minWidth: `${pageWidth + 2 * GAP}px` }">
        <div
          v-for="row in virtualizer.getVirtualItems()"
          :key="row.key as number"
          class="absolute inset-x-0 flex justify-center"
          :style="{ transform: `translateY(${row.start + GAP / 2}px)` }"
        >
          <img
            :src="transport.pageUrl(doc, row.index, renderWidth)"
            :alt="`Halaman ${row.index + 1}`"
            :style="{ width: `${pageWidth}px`, height: `${pageHeights[row.index]}px` }"
            class="bg-white shadow-md ring-1 ring-black/5"
            draggable="false"
          />
        </div>
      </div>
    </div>
    <div class="absolute bottom-4 left-1/2 flex -translate-x-1/2 items-center gap-1 rounded-full bg-neutral-800/85 px-2 py-1 text-xs text-white shadow-lg backdrop-blur">
      <button class="rounded-full px-2 py-0.5 hover:bg-white/15" aria-label="Perkecil" @click="setZoom(zoom / 1.2)">−</button>
      <button class="w-12 tabular-nums hover:underline" aria-label="Reset zoom" @click="setZoom(1)">{{ Math.round(zoom * 100) }}%</button>
      <button class="rounded-full px-2 py-0.5 hover:bg-white/15" aria-label="Perbesar" @click="setZoom(zoom * 1.2)">+</button>
    </div>
  </div>
</template>
