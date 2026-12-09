import { copyFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { defineConfig } from 'vitepress'
import { preview, sdkGroups, version } from './sdks'

const description = 'Build a Hub into your desktop app with Node.js, Python or Rust. Connect web, Android, iOS and macOS Clients over USB or Wi-Fi.'

export default defineConfig({
  title: 'Connekt',
  description,
  lang: 'en-US',
  appearance: true,
  cleanUrls: true,
  lastUpdated: true,
  srcExclude: ['releasing.md', 'design-system.md'],

  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/favicon.svg' }],
    ['meta', { name: 'theme-color', content: '#FF5A1F' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:title', content: 'Connekt | Hub and Client SDKs' }],
    ['meta', { property: 'og:description', content: description }],
    ['meta', { property: 'og:url', content: 'https://connekt.mobra.dev/' }],
  ],

  async buildEnd(site) {
    await copyFile(resolve(site.srcDir, '../THIRD_PARTY_NOTICES.md'), resolve(site.outDir, 'THIRD_PARTY_NOTICES.md'))
  },

  themeConfig: {
    logo: {
      light: '/logo-mark.svg',
      dark: '/logo-mark-dark.svg',
    },
    siteTitle: 'Connekt',

    nav: [
      { text: 'Guide', link: '/guide/getting-started', activeMatch: '/guide/' },
      ...sdkGroups,
      {
        text: 'Reference',
        activeMatch: '/(api|protocol|control-api|file-transfer)',
        items: [
          { text: 'API Reference', link: '/api' },
          { text: 'File Transfers', link: '/file-transfer' },
          { text: 'PC Control API', link: '/control-api' },
          { text: 'Wire Protocol (CK v1)', link: '/protocol' },
          { text: 'Security Policy', link: 'https://github.com/K0ST/Connekt/blob/main/.github/SECURITY.md' },
        ],
      },
      {
        text: `v${version}${preview ? ' preview' : ''}`,
        items: [
          { text: 'GitHub Releases', link: 'https://github.com/K0ST/Connekt/releases' },
          ...(preview ? [] : [
            { text: 'Maven Central', link: 'https://central.sonatype.com/artifact/dev.mobra/connekt-client' },
            { text: 'Swift Package Index', link: 'https://swiftpackageindex.com/K0ST/Connekt' },
            { text: 'npm (@connekt/hub)', link: 'https://www.npmjs.com/package/@connekt/hub' },
            { text: 'npm (@connekt/client)', link: 'https://www.npmjs.com/package/@connekt/client' },
            { text: 'PyPI (connekt-hub)', link: 'https://pypi.org/project/connekt-hub/' },
            { text: 'crates.io (connekt-hub)', link: 'https://crates.io/crates/connekt-hub' },
          ]),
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
          { text: 'Android USB Accessory', link: '/guide/android-usb' },
          { text: 'Stream Live Video', link: '/guide/video-stream' },
          { text: 'Storage & WebViews', link: '/guide/storage-and-webviews' },
          { text: 'Multiple Hubs & App IDs', link: '/control-api#separate-products' },
          { text: 'Production No-Op Builds', link: '/guide/no-op' },
          { text: 'Interactive Demos', link: '/guide/demos' },
        ],
      },
      ...sdkGroups,
      {
        text: 'Reference',
        items: [
          { text: 'API Reference', link: '/api' },
          { text: 'File Transfers', link: '/file-transfer' },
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
