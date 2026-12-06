import { defineConfig } from 'vitepress'

export default defineConfig({
  title: 'Connekt',
  description: 'USB-first cross-device communication SDK with optional Wi-Fi handover for PC, Android, iOS, and Web.',
  lang: 'en-US',
  appearance: true,
  cleanUrls: true,
  lastUpdated: true,
  srcExclude: ['releasing.md', 'design-system.md'],

  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/favicon.svg' }],
    ['meta', { name: 'theme-color', content: '#FF5A1F' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:title', content: 'Connekt - USB + Optional Wi-Fi Cross-Device SDK' }],
    ['meta', { property: 'og:description', content: 'USB-first cross-device communication SDK with optional Wi-Fi handover for PC, Android, iOS, and Web.' }],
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
          { text: 'Android (Kotlin)', link: '/sdks/android' },
          { text: 'iOS & macOS (Swift)', link: '/sdks/ios' },
          { text: 'TypeScript & Web', link: '/sdks/typescript' },
          { text: 'Python', link: '/sdks/python' },
          { text: 'Rust (connekt-core)', link: '/sdks/rust' },
        ],
      },
      {
        text: 'Reference',
        activeMatch: '/(api|protocol|control-api)',
        items: [
          { text: 'API Reference', link: '/api' },
          { text: 'PC Control API', link: '/control-api' },
          { text: 'Wire Protocol (CK v1)', link: '/protocol' },
          { text: 'Security Policy', link: 'https://github.com/K0ST/Connekt/blob/main/.github/SECURITY.md' },
        ],
      },
      {
        text: 'v0.2.0',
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
          { text: 'Getting Started', link: '/guide/getting-started' },
          { text: 'Why Connekt', link: '/guide/why-connekt' },
          { text: 'Architecture & Failover', link: '/guide/architecture' },
          { text: 'Multiple Hubs & App IDs', link: '/control-api#separate-products' },
          { text: 'Production No-Op Builds', link: '/guide/no-op' },
          { text: 'Interactive Demos', link: '/guide/demos' },
        ],
      },
      {
        text: 'SDK Guides',
        items: [
          { text: 'Android (Kotlin)', link: '/sdks/android' },
          { text: 'iOS & macOS (Swift)', link: '/sdks/ios' },
          { text: 'TypeScript & Web', link: '/sdks/typescript' },
          { text: 'Python', link: '/sdks/python' },
          { text: 'Rust (connekt-core)', link: '/sdks/rust' },
        ],
      },
      {
        text: 'Reference',
        items: [
          { text: 'API Reference', link: '/api' },
          { text: 'PC Control API', link: '/control-api' },
          { text: 'Wire Protocol (CK v1)', link: '/protocol' },
          { text: 'Security Policy', link: 'https://github.com/K0ST/Connekt/blob/main/.github/SECURITY.md' },
        ],
      },
      {
        text: 'Maintainers',
        items: [
          { text: 'Release Checks', link: '/guide/release-checks' },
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
