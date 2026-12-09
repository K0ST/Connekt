// Enable the preview notice and hide registry links for unpublished SDKs.
export const preview = false
export const version = '0.4.0'
export const previewNote = `The v${version} SDKs are in preview. The packages shown here have not been published yet.`

export const sdkGroups = [
  {
    text: 'Hub SDKs',
    items: [
      { text: 'Node.js / Electron', link: '/sdks/typescript' },
      { text: 'Python', link: '/sdks/python' },
      { text: 'Rust', link: '/sdks/rust' },
    ],
  },
  {
    text: 'Client SDKs',
    items: [
      { text: 'Web', link: '/sdks/web' },
      { text: 'Android (Kotlin)', link: '/sdks/android' },
      { text: 'iOS & macOS (Swift)', link: '/sdks/ios' },
    ],
  },
]
