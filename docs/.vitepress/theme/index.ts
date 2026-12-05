import DefaultTheme from 'vitepress/theme'
import type { Theme } from 'vitepress'
import HomeShowcase from './components/HomeShowcase.vue'
import ThemeDiagram from './components/ThemeDiagram.vue'
import MobileShowcase from './components/MobileShowcase.vue'
import './style.css'

export default {
  extends: DefaultTheme,
  enhanceApp({ app }) {
    app.component('HomeShowcase', HomeShowcase)
    app.component('ThemeDiagram', ThemeDiagram)
    app.component('MobileShowcase', MobileShowcase)
  },
} satisfies Theme
