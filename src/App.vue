<script setup lang="ts">
import { RouterView } from 'vue-router'
import { onMounted } from 'vue'
import AppTitleBar from '@/components/common/AppTitleBar.vue'
import AppSidebar from '@/components/common/AppSidebar.vue'
import StickerOverlay from '@/components/common/StickerOverlay.vue'
import McpApprovalDialog from '@/components/common/McpApprovalDialog.vue'
import McpToasts from '@/components/common/McpToasts.vue'
import { useServicesStore } from '@/stores/services'
import { useProjectsStore } from '@/stores/projects'
import { usePhpStore } from '@/stores/php'
import { useBinariesStore } from '@/stores/binaries'
import { useDatabasesStore } from '@/stores/databases'
import { useActivity } from '@/composables/useActivity'

const servicesStore = useServicesStore()
const projectsStore = useProjectsStore()
const phpStore = usePhpStore()
const binariesStore = useBinariesStore()
const databasesStore = useDatabasesStore()

// Changes the window didn't make itself - the supervisor, startup - refetch
// the stores that show them. Attached before the first fetches below, so a
// change landing in between isn't missed.
useActivity()

onMounted(() => {
  // Sidebar badges and the dashboard read from all of these, so they are loaded up front.
  servicesStore.fetchAll()
  // Restoring share status has to wait for the project list itself — it
  // checks each project's id against a running cloudflared tunnel, so a
  // reload while sharing is active doesn't show it as "not shared".
  projectsStore.fetchAll().then(() => projectsStore.restoreShareStatus())
  phpStore.fetchAll()
  binariesStore.fetchAll()
  // Best-effort: this one fails when MariaDB isn't running, which the
  // Databases page reports on its own rather than as a startup error.
  databasesStore.fetchAll()
})
</script>

<template>
  <!-- `bg-app` is the colourful backdrop every glass surface lets through;
       see the design-system notes in assets/main.css. -->
  <div class="bg-app flex h-screen flex-col text-neutral-900 dark:text-neutral-100">
    <AppTitleBar />

    <div class="flex min-h-0 flex-1">
      <AppSidebar class="mb-3 ml-3" />
      <!-- More room at the bottom than the top: the full-height views end
           flush with this edge, and without the gap their last row reads as
           clipped by the window rather than scrolled. -->
      <main class="min-w-0 flex-1 overflow-y-auto px-6 pt-5 pb-8">
        <!--
          Kept alive so switching pages is instant. Without this every route
          unmounts on the way out and remounts on the way back, which re-runs
          its `onMounted` fetch — and those fetches shell out to real binaries
          (the MariaDB client, `php -r`), so the page you just left came back
          blank for a few hundred milliseconds every single time.

          Views refresh on `onActivated` instead, which repaints the cached
          screen immediately and updates it underneath.
        -->
        <RouterView v-slot="{ Component }">
          <KeepAlive>
            <component :is="Component" />
          </KeepAlive>
        </RouterView>
      </main>
    </div>

    <StickerOverlay />
    <!-- Above everything: an AI app is waiting on the user's answer. -->
    <McpApprovalDialog />
    <!-- What AI apps change, as it happens. -->
    <McpToasts />
  </div>
</template>
