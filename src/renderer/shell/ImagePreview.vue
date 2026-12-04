<script setup lang="ts">
/**
 * 图片预览弹层：文件树图片、正文图片与 AI 附件共用。
 * 只显示图片本身，不套卡片外框；支持滚轮/按钮缩放、拖动平移、右键复制与 Esc 关闭。
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useUiStore } from '../stores/ui'
import { copyImageToClipboard } from '../lib/actions'
import Icon from '../components/Icon.vue'

const ui = useUiStore()

/** 缩放下限/上限：相对「适应窗口」的倍数 */
const MIN_SCALE = 0.25
const MAX_SCALE = 8
/** 拖动或点击的位移阈值，超过它就不再把这次操作当成「点空白关闭」 */
const DRAG_SLOP = 3

const stage = ref<HTMLElement | null>(null)
const image = ref<HTMLImageElement | null>(null)
const scale = ref(1)
const pan = ref({ x: 0, y: 0 })
const dragging = ref(false)
const menu = ref<{ x: number; y: number } | null>(null)
let dragStart: { x: number; y: number; panX: number; panY: number } | null = null
let dragMoved = false
// 指针捕获会把 click 的目标改成舞台，这里另记按下时是否落在图片上
let pressOnImage = false

const percentText = computed(() => `${Math.round(scale.value * 100)}%`)

function clampScale(value: number): number {
  return Math.min(MAX_SCALE, Math.max(MIN_SCALE, value))
}

/** 重置回「适应窗口」：100% 即刚好放得下整张图 */
function resetZoom(): void {
  scale.value = 1
  pan.value = { x: 0, y: 0 }
}

/**
 * 以某个焦点（相对舞台中心的像素偏移）缩放，焦点下的图像内容保持不动。
 * 缩放不超过 100% 时直接居中，避免小图被拖到角落。
 */
function zoomAt(next: number, focus = { x: 0, y: 0 }): void {
  const target = clampScale(next)
  if (Math.abs(target - scale.value) < 0.0005) return
  const anchorX = (focus.x - pan.value.x) / scale.value
  const anchorY = (focus.y - pan.value.y) / scale.value
  scale.value = target
  if (target <= 1) {
    pan.value = { x: 0, y: 0 }
    return
  }
  pan.value = { x: focus.x - anchorX * target, y: focus.y - anchorY * target }
}

function zoomIn(): void {
  zoomAt(scale.value * 1.25)
}

function zoomOut(): void {
  zoomAt(scale.value / 1.25)
}

/** 滚轮缩放：以指针位置为锚点，触控板与鼠标滚轮走同一条路径 */
function onWheel(event: WheelEvent): void {
  event.preventDefault()
  const rect = stage.value?.getBoundingClientRect()
  if (!rect) return
  const focus = {
    x: event.clientX - rect.left - rect.width / 2,
    y: event.clientY - rect.top - rect.height / 2
  }
  zoomAt(scale.value * Math.exp(-event.deltaY * 0.0015), focus)
}

/** 双击：放大态回到适应窗口，适应态直接放大到 200% */
function onStageDoubleClick(): void {
  if (scale.value > 1) resetZoom()
  else zoomAt(2)
}

/** 限制平移范围：至少留 60px 图片在视口内，免得把图拖丢 */
function clampPan(value: number, extent: number, view: number): number {
  const limit = Math.max(0, (extent + view) / 2 - 60)
  return Math.min(limit, Math.max(-limit, value))
}

function onPointerDown(event: PointerEvent): void {
  pressOnImage = event.target === image.value
  if (event.button !== 0 || scale.value <= 1) return
  dragStart = { x: event.clientX, y: event.clientY, panX: pan.value.x, panY: pan.value.y }
  dragMoved = false
  dragging.value = true
  ;(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId)
}

function onPointerMove(event: PointerEvent): void {
  const start = dragStart
  const stageEl = stage.value
  if (!start || !stageEl) return
  const dx = event.clientX - start.x
  const dy = event.clientY - start.y
  if (Math.abs(dx) + Math.abs(dy) > DRAG_SLOP) dragMoved = true
  const width = (image.value?.clientWidth ?? 0) * scale.value
  const height = (image.value?.clientHeight ?? 0) * scale.value
  pan.value = {
    x: clampPan(start.panX + dx, width, stageEl.clientWidth),
    y: clampPan(start.panY + dy, height, stageEl.clientHeight)
  }
}

function onPointerUp(event: PointerEvent): void {
  if (!dragStart) return
  const target = event.currentTarget as HTMLElement
  if (target.hasPointerCapture(event.pointerId)) target.releasePointerCapture(event.pointerId)
  dragStart = null
  dragging.value = false
}

/** 点空白处关闭；刚拖动过、按在图片上或刚点过右键菜单时不关 */
function onStageClick(event: MouseEvent): void {
  if (menu.value) {
    menu.value = null
    return
  }
  const moved = dragMoved
  dragMoved = false
  if (moved || pressOnImage) return
  if (event.target !== stage.value) return
  ui.closeImage()
}

function openMenu(event: MouseEvent): void {
  event.preventDefault()
  event.stopPropagation()
  menu.value = {
    x: Math.min(event.clientX, window.innerWidth - 150),
    y: Math.min(event.clientY, window.innerHeight - 52)
  }
}

async function copyImage(): Promise<void> {
  menu.value = null
  if (!ui.imagePreview) return
  await copyImageToClipboard(ui.imagePreview.src)
}

function onKeydown(event: KeyboardEvent): void {
  if (!ui.imagePreview) return
  if (event.key === 'Escape') {
    if (menu.value) {
      menu.value = null
      return
    }
    ui.closeImage()
    return
  }
  if (event.key === '+' || event.key === '=') {
    event.preventDefault()
    // 预览浮在编辑器上方，缩放键不能再落进正文
    event.stopPropagation()
    zoomIn()
  } else if (event.key === '-' || event.key === '_') {
    event.preventDefault()
    event.stopPropagation()
    zoomOut()
  } else if (event.key === '0') {
    event.preventDefault()
    event.stopPropagation()
    resetZoom()
  }
}

// 换图片时回到适应窗口，避免带着上一张的缩放和偏移
watch(
  () => ui.imagePreview?.src,
  () => {
    menu.value = null
    resetZoom()
  }
)

// 捕获阶段拦下缩放键，避免 CodeMirror 先把字符写进正文
onMounted(() => window.addEventListener('keydown', onKeydown, true))
onBeforeUnmount(() => window.removeEventListener('keydown', onKeydown, true))
</script>

<template>
  <div
    v-if="ui.imagePreview"
    class="image-backdrop"
    role="dialog"
    aria-modal="true"
    :aria-label="ui.imagePreview.title"
  >
    <div
      ref="stage"
      class="image-stage"
      :class="{ zoomed: scale > 1, dragging }"
      @wheel.prevent="onWheel"
      @dblclick="onStageDoubleClick"
      @click="onStageClick"
      @pointerdown="onPointerDown"
      @pointermove="onPointerMove"
      @pointerup="onPointerUp"
      @pointercancel="onPointerUp"
    >
      <img
        ref="image"
        :src="ui.imagePreview.src"
        :alt="ui.imagePreview.title"
        draggable="false"
        :style="{ transform: `translate(${pan.x}px, ${pan.y}px) scale(${scale})` }"
        @contextmenu="openMenu"
      />
    </div>

    <div class="image-caption">
      <b>{{ ui.imagePreview.title }}</b>
      <span v-if="ui.imagePreview.meta">{{ ui.imagePreview.meta }}</span>
    </div>

    <button type="button" class="image-close" aria-label="关闭预览" @click="ui.closeImage()">
      <Icon name="x" :size="16" />
    </button>

    <div class="image-zoom" role="group" aria-label="图片缩放">
      <button type="button" aria-label="缩小" :disabled="scale <= MIN_SCALE" @click="zoomOut">
        <Icon name="minus" :size="14" />
      </button>
      <button type="button" class="image-percent" title="恢复适应窗口" @click="resetZoom">
        {{ percentText }}
      </button>
      <button type="button" aria-label="放大" :disabled="scale >= MAX_SCALE" @click="zoomIn">
        <Icon name="plus" :size="14" />
      </button>
    </div>

    <div
      v-if="menu"
      class="image-menu"
      :style="{ left: `${menu.x}px`, top: `${menu.y}px` }"
      @pointerdown.stop
      @contextmenu.prevent
    >
      <button type="button" @click="copyImage">复制图片</button>
    </div>
  </div>
</template>

<style scoped>
.image-backdrop {
  --lb-fg: rgba(255, 255, 255, 0.94);
  --lb-panel: rgba(44, 50, 46, 0.9);
  --lb-line: rgba(255, 255, 255, 0.22);
  position: fixed;
  inset: 0;
  z-index: 90;
  /* 和原来的预览一致：半透明深色 + 轻微模糊，能看见背后的界面 */
  background: rgba(20, 24, 21, 0.55);
  backdrop-filter: blur(3px);
}

/* 舞台铺满窗口，图片直接浮在遮罩上：没有卡片、没有边框 */
.image-stage {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  touch-action: none;
  user-select: none;
}

.image-stage.zoomed {
  cursor: grab;
}

.image-stage.dragging {
  cursor: grabbing;
}

.image-stage img {
  max-width: 92vw;
  max-height: 88vh;
  object-fit: contain;
  -webkit-user-drag: none;
  /* 透明图片才看得到棋盘格，给透明底一点参照 */
  background-image:
    linear-gradient(
      45deg,
      rgba(255, 255, 255, 0.06) 25%,
      transparent 25%,
      transparent 75%,
      rgba(255, 255, 255, 0.06) 75%
    ),
    linear-gradient(
      45deg,
      rgba(255, 255, 255, 0.06) 25%,
      transparent 25%,
      transparent 75%,
      rgba(255, 255, 255, 0.06) 75%
    );
  background-size: 18px 18px;
  background-position:
    0 0,
    9px 9px;
  /* 遮罩是半透明的，阴影只做轻分离，太重会在浅色底上糊成一块深色板 */
  box-shadow: 0 14px 44px rgba(0, 0, 0, 0.28);
  transform-origin: center center;
  will-change: transform;
}

.image-caption {
  position: absolute;
  top: 16px;
  left: 18px;
  max-width: min(62vw, 560px);
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 6px 11px;
  border-radius: 8px;
  color: var(--lb-fg);
  background: var(--lb-panel);
  border: 1px solid var(--lb-line);
  backdrop-filter: blur(8px);
  pointer-events: none;
}

.image-caption b {
  font-size: 12px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.image-caption span {
  font-size: 10px;
  opacity: 0.7;
}

.image-close {
  position: absolute;
  top: 14px;
  right: 16px;
  width: 34px;
  height: 34px;
  border-radius: 50%;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--lb-fg);
  background: var(--lb-panel);
  border: 1px solid var(--lb-line);
  backdrop-filter: blur(8px);
}

.image-close:hover {
  background: rgba(255, 255, 255, 0.22);
}

.image-zoom {
  position: absolute;
  left: 50%;
  bottom: 22px;
  transform: translateX(-50%);
  display: flex;
  align-items: center;
  gap: 2px;
  padding: 3px;
  border-radius: 999px;
  color: var(--lb-fg);
  background: var(--lb-panel);
  border: 1px solid var(--lb-line);
  backdrop-filter: blur(8px);
}

.image-zoom button {
  height: 28px;
  min-width: 30px;
  padding: 0 6px;
  border-radius: 999px;
  display: flex;
  align-items: center;
  justify-content: center;
  color: inherit;
}

.image-zoom button:hover:not(:disabled) {
  background: rgba(255, 255, 255, 0.16);
}

.image-zoom button:disabled {
  opacity: 0.35;
  cursor: default;
}

.image-percent {
  min-width: 54px;
  font-size: 11px;
  font-variant-numeric: tabular-nums;
}

.image-menu {
  position: fixed;
  z-index: 95;
  min-width: 132px;
  padding: 5px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--card);
  box-shadow: 0 14px 40px rgba(0, 0, 0, 0.28);
}

.image-menu button {
  width: 100%;
  padding: 6px 9px;
  border-radius: 5px;
  font-size: 11px;
  color: var(--text);
  text-align: left;
  background: transparent;
}

.image-menu button:hover {
  background: var(--hover);
}
</style>
