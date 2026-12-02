<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { useMcpStore } from '@/stores/mcp'

/**
 * Rezure's own approval dialog for MCP (TahapMCP-09): a destructive action
 * an AI app asked for at the Auto (safe) level, when the app can't ask the user
 * itself. The only confirmation Rezure shows for MCP.
 *
 * The backend decides everything — what's asked, for how long, what an
 * answer means — and brings the window forward. This shows the oldest
 * question with its countdown and sends Allow or Deny. Mounted once, in
 * `App.vue`.
 */
const mcp = useMcpStore()

const current = computed(() => mcp.approvals[0] ?? null)
const now = ref(Date.now())
const sending = ref(false)

const secondsLeft = computed(() => {
  if (!current.value) return 0
  return Math.max(0, Math.ceil((current.value.expiresAt - now.value) / 1000))
})

const countdown = computed(() => {
  const s = secondsLeft.value
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`
})

async function answer(allow: boolean) {
  if (!current.value || sending.value) return
  sending.value = true
  try {
    await mcp.respondApproval(current.value.id, allow)
  } finally {
    sending.value = false
  }
}

let timer: ReturnType<typeof setInterval> | undefined
let unlisten: UnlistenFn | undefined

onMounted(async () => {
  timer = setInterval(() => (now.value = Date.now()), 1000)
  unlisten = await mcp.watchApprovals()
})

onUnmounted(() => {
  if (timer) clearInterval(timer)
  unlisten?.()
})
</script>

<template>
  <div
    v-if="current"
    class="glass-scrim fixed inset-0 z-[60] flex items-center justify-center p-4"
    role="alertdialog"
    aria-labelledby="mcp-approval-title"
  >
    <div class="glass-strong relative w-full max-w-md rounded-3xl p-6">
      <h2 id="mcp-approval-title" class="text-xl font-bold tracking-tight">
        {{ current.client }} needs your approval
      </h2>
      <p class="mt-1 text-sm text-neutral-500">
        An AI app connected over MCP wants to do something that can't be undone.
      </p>

      <div class="mt-4 rounded-2xl bg-white/50 p-4 dark:bg-white/5">
        <p class="text-base font-semibold text-neutral-900 dark:text-neutral-100">
          {{ current.action }}
        </p>
        <p v-if="current.impact" class="mt-1 text-sm text-neutral-600 dark:text-neutral-300">
          {{ current.impact }}
        </p>
        <p class="mt-2 font-mono text-xs text-neutral-500">{{ current.tool }}</p>
      </div>

      <p class="mt-4 text-xs text-neutral-500">
        Allow applies to this one call only. No answer in
        <span class="font-semibold tabular-nums">{{ countdown }}</span> counts as Deny.
        <template v-if="mcp.approvals.length > 1">
          {{ mcp.approvals.length - 1 }} more waiting after this one.
        </template>
      </p>
      <p v-if="mcp.approvalError" class="mt-2 text-xs text-red-600 dark:text-red-400">
        {{ mcp.approvalError }}
      </p>

      <div class="mt-5 flex justify-end gap-2">
        <button
          type="button"
          class="glass-btn rounded-full px-4 py-2 text-sm font-semibold text-neutral-700 transition disabled:opacity-50 dark:text-neutral-200"
          :disabled="sending"
          @click="answer(false)"
        >
          Deny
        </button>
        <button
          type="button"
          class="rounded-full bg-red-600 px-4 py-2 text-sm font-semibold text-white transition hover:bg-red-700 disabled:opacity-50"
          :disabled="sending"
          @click="answer(true)"
        >
          Allow
        </button>
      </div>
    </div>
  </div>
</template>
