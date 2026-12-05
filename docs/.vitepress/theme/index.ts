import DefaultTheme from 'vitepress/theme'
import type { Theme } from 'vitepress'
import HomeLanding from './components/HomeLanding.vue'
import ThemeDiagram from './components/ThemeDiagram.vue'
import './style.css'
import './home.css'

export default {
  extends: DefaultTheme,
  enhanceApp({ app }) {
    app.component('HomeLanding', HomeLanding)
    app.component('ThemeDiagram', ThemeDiagram)
  },
} satisfies Theme
