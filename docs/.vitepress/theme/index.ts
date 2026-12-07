import DefaultTheme from 'vitepress/theme'
import { h } from 'vue'
import { useData, type Theme } from 'vitepress'
import { preview, previewNote } from '../sdks'
import HomeLanding from './components/HomeLanding.vue'
import ThemeDiagram from './components/ThemeDiagram.vue'
import './style.css'
import './home.css'

export default {
  extends: DefaultTheme,
  Layout() {
    const { page } = useData()
    return h(DefaultTheme.Layout, null, {
      'doc-before': () => preview && /^(sdks\/|guide\/(getting-started|no-op)\.md|api\.md)/.test(page.value.relativePath)
        ? h('p', { class: 'ck-preview-note' }, previewNote)
        : null,
    })
  },
  enhanceApp({ app }) {
    app.component('HomeLanding', HomeLanding)
    app.component('ThemeDiagram', ThemeDiagram)
  },
} satisfies Theme
