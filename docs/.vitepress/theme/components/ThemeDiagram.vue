<script setup lang="ts">
import heroDark from '../../../assets/hero-dark.svg'
import heroLight from '../../../assets/hero-light.svg'
import failoverDark from '../../../assets/failover-dark.svg'
import failoverLight from '../../../assets/failover-light.svg'
import archDark from '../../../assets/architecture-dark.svg'
import archLight from '../../../assets/architecture-light.svg'

const props = defineProps<{
  name: 'hero' | 'failover' | 'architecture'
  alt?: string
}>()

const map = {
  hero: { dark: heroDark, light: heroLight, alt: 'Connekt Architecture Overview' },
  failover: { dark: failoverDark, light: failoverLight, alt: 'Connekt USB to LAN Wi-Fi Hot-Standby Failover Animation' },
  architecture: { dark: archDark, light: archLight, alt: 'Connekt Multi-App Hub System Architecture' },
}

const item = map[props.name]
</script>

<template>
  <div class="ck-diagram-wrap">
    <img class="ck-only-light" :src="item.light" :alt="props.alt || item.alt" />
    <img class="ck-only-dark" :src="item.dark" :alt="props.alt || item.alt" />
  </div>
</template>
