import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type {
  CodeEditor,
  CodeEditorInfo,
  Settings,
  SettingsPatch,
  StoragePaths,
} from '@/types/settings'

function errorMessage(e: unknown): string {
  if (typeof e === 'string') return e
  if (e instanceof Error) return e.message
  return 'Something went wrong.'
}

export const useSettingsStore = defineStore('settings', () => {
  const defaultPort = ref(80)
  /** Mirrors the persisted setting. There is no control for it in the UI -
   *  usage data is on unless `settings.json` says otherwise - so this is
   *  read-only state, kept because the backend still sends it. */
  const shareUsageData = ref(true)
  const activePhpVersion = ref<string | null>(null)
  const startWithWindows = ref(false)
  const keepInTrayOnClose = ref(false)
  const notifyOnCrash = ref(false)
  const autoWriteHosts = ref(false)
  /** The editor a project's "Open in editor" button opens it in. */
  const codeEditor = ref<CodeEditor>('vscode')
  /** Every editor Rezure can open a project in, with which are installed. */
  const editors = ref<CodeEditorInfo[]>([])
  /** The chosen editor's entry, for its name and icon. `null` until
   *  `fetchEditors` has run. */
  const currentEditor = computed(
    () => editors.value.find((editor) => editor.id === codeEditor.value) ?? null,
  )
  /** Service ids started as soon as Rezure opens. */
  const startOnLaunch = ref<string[]>([])
  /** Whether `fetchAll` has run — the Services page reads `startOnLaunch`
   *  without ever visiting Settings. */
  const loaded = ref(false)

  const storagePaths = ref<StoragePaths | null>(null)
  const error = ref<string | null>(null)
  const saving = ref(false)

  function apply(settings: Settings) {
    defaultPort.value = settings.defaultPort
    shareUsageData.value = settings.shareUsageData
    activePhpVersion.value = settings.activePhpVersion
    startWithWindows.value = settings.startWithWindows
    keepInTrayOnClose.value = settings.keepInTrayOnClose
    notifyOnCrash.value = settings.notifyOnCrash
    autoWriteHosts.value = settings.autoWriteHosts
    startOnLaunch.value = settings.startOnLaunch
    codeEditor.value = settings.codeEditor
    loaded.value = true
  }

  async function fetchAll() {
    try {
      apply(await invoke<Settings>('get_settings'))
    } catch (e) {
      error.value = errorMessage(e)
    }
  }

  async function fetchStoragePaths() {
    try {
      storagePaths.value = await invoke<StoragePaths>('storage_paths')
    } catch {
      // Informational only — a Settings page that can't show its "where
      // things live" panel shouldn't otherwise be unusable.
      storagePaths.value = null
    }
  }

  /** Re-checked on every visit to Settings and Projects, so an editor
   *  installed while Rezure is open shows up without a restart. */
  async function fetchEditors() {
    try {
      editors.value = await invoke<CodeEditorInfo[]>('list_code_editors')
    } catch {
      // The button still works without the list - it just shows a generic
      // glyph and name.
      editors.value = []
    }
  }

  async function update(patch: SettingsPatch) {
    saving.value = true
    error.value = null
    try {
      apply(await invoke<Settings>('update_settings', { patch }))
      return true
    } catch (e) {
      error.value = errorMessage(e)
      return false
    } finally {
      saving.value = false
    }
  }

  /** Marks a service to start, or not, when Rezure opens. */
  async function setServiceStartsOnLaunch(id: string, on: boolean) {
    error.value = null
    try {
      apply(await invoke<Settings>('set_service_starts_on_launch', { id, on }))
      return true
    } catch (e) {
      error.value = errorMessage(e)
      return false
    }
  }

  const setDefaultPort = (port: number) => update({ defaultPort: port })
  const setStartWithWindows = (enabled: boolean) => update({ startWithWindows: enabled })
  const setKeepInTrayOnClose = (enabled: boolean) => update({ keepInTrayOnClose: enabled })
  const setNotifyOnCrash = (enabled: boolean) => update({ notifyOnCrash: enabled })
  const setAutoWriteHosts = (enabled: boolean) => update({ autoWriteHosts: enabled })
  const setCodeEditor = (editor: CodeEditor) => update({ codeEditor: editor })

  return {
    defaultPort,
    shareUsageData,
    activePhpVersion,
    startWithWindows,
    keepInTrayOnClose,
    notifyOnCrash,
    autoWriteHosts,
    startOnLaunch,
    codeEditor,
    editors,
    currentEditor,
    loaded,
    storagePaths,
    error,
    saving,
    fetchAll,
    fetchStoragePaths,
    fetchEditors,
    setDefaultPort,
    setStartWithWindows,
    setKeepInTrayOnClose,
    setNotifyOnCrash,
    setAutoWriteHosts,
    setCodeEditor,
    setServiceStartsOnLaunch,
  }
})
