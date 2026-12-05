import { defineConfig } from 'vitepress'

export default defineConfig({
  title: 'Connekt',
  description: 'High-efficiency, zero-config USB + LAN cross-device communication SDK for PC, Android, iOS, and Web.',
  lang: 'en-US',
  cleanUrls: true,
  lastUpdated: true,

  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/favicon.svg' }],
    ['meta', { name: 'theme-color', content: '#FF5A1F' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:title', content: 'Connekt - Zero-Config USB + LAN Cross-Device SDK' }],
    ['meta', { property: 'og:description', content: 'High-efficiency, zero-config USB + LAN cross-device communication SDK for PC, Android, iOS, and Web.' }],
    ['meta', { property: 'og:url', content: 'https://connekt.mobra.dev/' }],
    ['link', { rel: 'preconnect', href: 'https://fonts.googleapis.com' }],
    ['link', { rel: 'preconnect', href: 'https://fonts.gstatic.com', crossorigin: '' }],
    [
      'link',
      {
        rel: 'stylesheet',
        href: 'https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500;600&family=Oxanium:wght@600;700&family=Space+Grotesk:wght@500;600;700&display=swap',
      },
    ],
  ],

  themeConfig: {
    logo: {
      light: '/logo-mark.svg',
      dark: '/logo-mark-dark.svg',
    },
    siteTitle: 'Connekt',

    nav: [
      { text: 'Guide', link: '/guide/getting-started', activeMatch: '/guide/' },
      {
        text: 'SDKs',
        activeMatch: '/sdks/',
        items: [
          { text: 'iOS (SwiftPM)', link: '/sdks/ios' },
          { text: 'Android (Kotlin)', link: '/sdks/android' },
          { text: 'TypeScript & Web', link: '/sdks/typescript' },
          { text: 'Python', link: '/sdks/python' },
          { text: 'Rust (connekt-core)', link: '/sdks/rust' },
        ],
      },
      {
        text: 'Reference',
        activeMatch: '/(api|protocol|control-api|design-system|releasing)',
        items: [
          { text: 'Unified API Contract', link: '/api' },
          { text: 'Wire Protocol (CK v1)', link: '/protocol' },
          { text: 'PC Control API', link: '/control-api' },
          { text: 'Design System', link: '/design-system' },
          { text: 'Releasing & Verification', link: '/releasing' },
        ],
      },
      { text: 'Demos', link: '/guide/demos' },
      {
        text: 'v0.1.0',
        items: [
          { text: 'GitHub Releases', link: 'https://github.com/K0ST/Connekt/releases' },
          { text: 'Maven Central', link: 'https://central.sonatype.com/artifact/dev.mobra.connekt/connekt-sdk' },
          { text: 'npm (@connekt/client)', link: 'https://www.npmjs.com/package/@connekt/client' },
          { text: 'PyPI (connekt)', link: 'https://pypi.org/project/connekt/' },
          { text: 'crates.io (connekt-core)', link: 'https://crates.io/crates/connekt-core' },
        ],
      },
    ],

    sidebar: [
      {
        text: 'Guide',
        items: [
          { text: 'Why Connekt', link: '/guide/why-connekt' },
          { text: 'Getting Started', link: '/guide/getting-started' },
          { text: 'Architecture & Failover', link: '/guide/architecture' },
          { text: 'Production No-Op Builds', link: '/guide/no-op' },
          { text: 'Interactive Demos', link: '/guide/demos' },
        ],
      },
      {
        text: 'SDK Guides',
        items: [
          { text: 'iOS (Swift)', link: '/sdks/ios' },
          { text: 'Android (Kotlin)', link: '/sdks/android' },
          { text: 'TypeScript & Web', link: '/sdks/typescript' },
          { text: 'Python', link: '/sdks/python' },
          { text: 'Rust (connekt-core)', link: '/sdks/rust' },
        ],
      },
      {
        text: 'Reference',
        items: [
          { text: 'Unified API Contract', link: '/api' },
          { text: 'Wire Protocol (CK v1)', link: '/protocol' },
          { text: 'PC Control API', link: '/control-api' },
          { text: 'Design System', link: '/design-system' },
          { text: 'Releasing & Verification', link: '/releasing' },
        ],
      },
    ],

    search: {
      provider: 'local',
    },

    socialLinks: [
      { icon: 'github', link: 'https://github.com/K0ST/Connekt' },
    ],

    editLink: {
      pattern: 'https://github.com/K0ST/Connekt/edit/main/docs/:path',
      text: 'Edit this page on GitHub',
    },

    footer: {
      message: 'Released under the MIT License.',
      copyright: 'Copyright (c) 2026 K0ST / Mobra Dev',
    },
  },
})
