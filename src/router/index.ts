import { createRouter, createWebHistory } from 'vue-router'

import DashboardView from '../views/DashboardView.vue'
import ProjectsView from '../views/ProjectsView.vue'
import DatabasesView from '../views/DatabasesView.vue'
import SwitchView from '../views/SwitchView.vue'
import PhpExtensionsView from '../views/PhpExtensionsView.vue'
import McpView from '../views/McpView.vue'
import LogsView from '../views/LogsView.vue'
import SettingsView from '../views/SettingsView.vue'
import SupportView from '../views/SupportView.vue'
import ChangelogView from '../views/ChangelogView.vue'
import SupportDeveloperView from '../views/SupportDeveloperView.vue'
import AppearanceView from '../views/AppearanceView.vue'
import DecorationsView from '../views/DecorationsView.vue'
import AboutView from '../views/AboutView.vue'

// Imported eagerly rather than as `() => import(...)`. Code-splitting pays off
// when chunks travel over a network and most users never open most routes —
// neither is true here: eight screens, all bundled into the installer, all on
// local disk. Lazy loading only bought a blank frame on each route's first
// visit, so the whole app is loaded up front and every menu switch is instant.
const router = createRouter({
  history: createWebHistory(import.meta.env.BASE_URL),
  routes: [
    {
      path: '/',
      name: 'dashboard',
      component: DashboardView,
    },
    {
      path: '/projects',
      name: 'projects',
      component: ProjectsView,
    },
    {
      path: '/databases',
      name: 'databases',
      component: DatabasesView,
    },
    {
      path: '/switch',
      name: 'switch',
      component: SwitchView,
    },
    {
      path: '/php-extensions',
      name: 'php-extensions',
      component: PhpExtensionsView,
    },
    {
      path: '/mcp',
      name: 'mcp',
      component: McpView,
    },
    {
      path: '/logs',
      name: 'logs',
      component: LogsView,
    },
    {
      path: '/settings',
      name: 'settings',
      component: SettingsView,
    },
    {
      path: '/support',
      name: 'support',
      component: SupportView,
    },
    {
      path: '/changelog',
      name: 'changelog',
      component: ChangelogView,
    },
    {
      path: '/donate',
      name: 'donate',
      component: SupportDeveloperView,
    },
    {
      path: '/appearance',
      name: 'appearance',
      component: AppearanceView,
    },
    {
      path: '/decorations',
      name: 'decorations',
      component: DecorationsView,
    },
    {
      path: '/about',
      name: 'about',
      component: AboutView,
    },
  ],
})

export default router
