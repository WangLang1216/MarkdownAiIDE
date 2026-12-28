<script setup lang="ts">
/**
 * 目录分隔条：拖动调整目录宽度，双击恢复默认。
 */
import { onBeforeUnmount } from 'vue'
import { useUiStore } from '../stores/ui'

const ui = useUiStore()
let dragging = false
let startX = 0
let startWidth = 0

function onPointerDown(event: PointerEvent): void {
  dragging = true
  startX = event.clientX
  startWidth = ui.outlineWidth
  ;(event.target as HTMLElement).setPointerCapture(event.pointerId)
  document.body.style.cursor = 'col-resize'
  document.body.style.userSelect = 'none'
  window.addEventListener('pointermove', onPointerMove)
  window.addEventListener('pointerup', onPointerUp)
}

function onPointerMove(event: PointerEvent): void {
  if (!dragging) return
  ui.setOutlineWidth(startWidth + (event.clientX - startX))
}

function onPointerUp(): void {
  dragging = false
  document.body.style.cursor = ''
  document.body.style.userSelect = ''
  window.removeEventListener('pointermove', onPointerMove)
  window.removeEventListener('pointerup', onPointerUp)
}

function reset(): void {
  ui.setOutlineWidth(238)
}

onBeforeUnmount(onPointerUp)
</script>

<template>
  <div
    class="resizer outline-resizer"
    role="separator"
    aria-label="调整目录宽度"
    aria-orientation="vertical"
    tabindex="0"
    @pointerdown.prevent="onPointerDown"
    @dblclick="reset"
  />
</template>
