<script setup lang="ts">
import { computed, ref } from 'vue'
import { useBackendTransport, type DocHandle, type OutputFile, type SplitMode } from '../composables/useBackendTransport'
import { useDocuments } from '../stores/documents'

const props = defineProps<{ doc: DocHandle }>()
const transport = useBackendTransport()
const docs = useDocuments()

const kind = ref<SplitMode['kind']>('ranges')
const ranges = ref('')
const every = ref(1)
const maxMb = ref(5)
const results = ref<OutputFile[]>([])

const mode = computed<SplitMode>(() => {
  switch (kind.value) {
    case 'ranges': return { kind: 'ranges', ranges: ranges.value }
    case 'every': return { kind: 'every', n: every.value }
    case 'max_size': return { kind: 'max_size', bytes: Math.round(maxMb.value * 1024 * 1024) }
    default: return { kind: 'bookmarks' }
  }
})

async function run() {
  results.value = []
  const out = await docs.busy(() => transport.split(props.doc, mode.value))
  if (out) results.value = out
}

const field = 'w-full rounded-md border border-black/15 bg-white px-2 py-1 dark:border-white/15 dark:bg-neutral-900'
</script>

<template>
  <form class="flex flex-col gap-2" @submit.prevent="run">
    <label class="text-xs font-medium text-neutral-500" for="split-kind">Pisah / ekstrak</label>
    <select id="split-kind" v-model="kind" :class="field">
      <option value="ranges">Rentang halaman</option>
      <option value="every">Setiap N halaman</option>
      <option value="max_size">Ukuran file maksimal</option>
      <option value="bookmarks">Per bookmark utama</option>
    </select>
    <input v-if="kind === 'ranges'" v-model="ranges" :class="field" placeholder="1-5, 8, 12-20" aria-label="Rentang halaman" required />
    <label v-else-if="kind === 'every'" class="flex items-center gap-2">
      <input v-model.number="every" type="number" min="1" :max="doc.info.page_count" :class="field" required />
      <span class="shrink-0 text-neutral-500">halaman</span>
    </label>
    <label v-else-if="kind === 'max_size'" class="flex items-center gap-2">
      <input v-model.number="maxMb" type="number" min="0.1" step="0.1" :class="field" required />
      <span class="shrink-0 text-neutral-500">MB</span>
    </label>
    <button class="rounded-md bg-neutral-800 px-3 py-1 font-medium text-white hover:bg-neutral-700 disabled:opacity-40 dark:bg-neutral-200 dark:text-neutral-900" :disabled="docs.loading > 0">
      Pisah PDF
    </button>
    <ul v-if="results.length" class="mt-1 flex flex-col gap-1 text-xs">
      <li v-for="r in results" :key="r.name" class="truncate">
        <a v-if="r.href" :href="r.href" :download="r.name" class="text-blue-600 hover:underline dark:text-blue-400">{{ r.name }}</a>
        <span v-else :title="r.path">{{ r.name }}</span>
      </li>
    </ul>
  </form>
</template>
