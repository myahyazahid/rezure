<script setup lang="ts">
import { nextTick, onMounted, onUnmounted } from 'vue'
import { useRouter } from 'vue-router'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { useMcpStore } from '@/stores/mcp'

/**
 * Toasts for what an AI app does over MCP (TahapMCP-12): a notice, not a
 * question - the change already happened. Bursts from one app arrive as one
 * toast; destructive changes and sharing use the warning style (see
 * `mcpToasts.ts`). Mounted once, in `App.vue`.
 */
const mcp = useMcpStore()
const router = useRouter()

let unlisten: UnlistenFn | undefined

onMounted(async () => {
  unlisten = await mcp.watchToasts()
})

onUnmounted(() => unlisten?.())

async function openHistory(id: number) {
  mcp.dismissToast(id)
  await router.push({ name: 'settings' })
  await nextTick()
  document.getElementById('mcp-history')?.scrollIntoView({ behavior: 'smooth' })
}
</script>

<template>
  <div
    class="pointer-events-none fixed right-4 bottom-4 z-50 flex w-80 flex-col gap-2"
    aria-live="polite"
  >
    <div
      v-for="toast in mcp.toasts"
      :key="toast.id"
      class="glass-strong pointer-events-auto rounded-2xl p-3 text-sm shadow-lg"
      :class="toast.warning ? 'ring-2 ring-amber-500/70' : ''"
      role="status"
    >
      <div class="flex items-start gap-2">
        <span
          class="mt-1 h-2 w-2 shrink-0 rounded-full"
          :class="toast.warning ? 'bg-amber-500' : toast.failed ? 'bg-red-500' : 'bg-accent-500'"
          aria-hidden="true"
        />
        <div class="min-w-0 flex-1">
          <p class="font-semibold text-neutral-900 dark:text-neutral-100">{{ toast.message }}</p>
          <ul
            v-if="toast.lines.length"
            class="mt-1 space-y-0.5 text-xs text-neutral-600 dark:text-neutral-300"
          >
            <li v-for="(line, index) in toast.lines.slice(0, 4)" :key="index" class="truncate">
              {{ line }}
            </li>
            <li v-if="toast.lines.length > 4" class="text-neutral-500">
              and {{ toast.lines.length - 4 }} more
            </li>
          </ul>
          <button
            type="button"
            class="mt-1 text-xs font-semibold text-accent-600 underline dark:text-accent-400"
            @click="openHistory(toast.id)"
          >
            See the history
          </button>
        </div>
        <button
          type="button"
          class="text-neutral-400 hover:text-neutral-700 dark:hover:text-neutral-200"
          aria-label="Dismiss"
          @click="mcp.dismissToast(toast.id)"
        >
          ×
        </button>
      </div>
    </div>
  </div>
</template>
