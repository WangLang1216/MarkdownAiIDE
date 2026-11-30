<script setup lang="ts" generic="T extends string">
/**
 * 统一下拉选择器：触发器 + 「切换模型」同款弹层。
 * 支持表单字段 / 行内文本 / 胶囊三种触发器外观，弹层可向上或向下展开。
 */
import { computed, nextTick, ref } from 'vue'
import Icon from './Icon.vue'
import type { PickerOption } from './picker'

const props = withDefaults(
  defineProps<{
    id?: string
    modelValue: T
    options: PickerOption<T>[]
    /** 弹层顶部小标题；留空则不显示标题行 */
    heading?: string
    ariaLabel?: string
    /** 弹层展开方向：表单字段用 bottom，贴近窗口底部的工具条用 top */
    placement?: 'top' | 'bottom'
    /** 弹层水平对齐：靠近窗口右侧的触发器用 end，避免溢出窗口 */
    align?: 'start' | 'end'
    /** 触发器外观：表单字段 / 行内文本 / 胶囊按钮 */
    variant?: 'field' | 'inline' | 'chip'
    /** 触发器左侧图标（field / chip 形态） */
    icon?: string
    /** 弹层是否至少与触发器同宽 */
    stretch?: boolean
    disabled?: boolean
  }>(),
  {
    placement: 'bottom',
    align: 'start',
    variant: 'field',
    stretch: true,
    disabled: false
  }
)

const emit = defineEmits<{ 'update:modelValue': [value: T] }>()

const open = ref(false)
/** 下方空间不足时自动向上展开，避免在长表单底部被弹窗裁掉 */
const flipped = ref(false)
const root = ref<HTMLElement | null>(null)
const trigger = ref<HTMLButtonElement | null>(null)
const menu = ref<HTMLElement | null>(null)

const effectivePlacement = computed(() =>
  flipped.value ? (props.placement === 'bottom' ? 'top' : 'bottom') : props.placement
)

const selected = computed(() => props.options.find((option) => option.value === props.modelValue))
const hasIcons = computed(() => props.options.some((option) => Boolean(option.icon)))
const hasDescriptions = computed(() => props.options.some((option) => Boolean(option.description)))
const menuId = computed(() => `${props.id ?? 'picker'}-menu`)

function availableItems(): HTMLButtonElement[] {
  return Array.from(
    menu.value?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]:not([aria-disabled="true"])') ?? []
  )
}

async function toggle(): Promise<void> {
  if (props.disabled) return
  if (open.value) {
    close()
    return
  }
  open.value = true
  await nextTick()
  adjustPlacement()
  const items = availableItems()
  const current = items.find((item) => item.getAttribute('aria-checked') === 'true')
  ;(current ?? items[0])?.focus()
}

/** 依据视口剩余空间切换展开方向；放到别的容器里时也按窗口边界判断 */
function adjustPlacement(): void {
  const triggerEl = trigger.value
  const menuEl = menu.value
  if (!triggerEl || !menuEl) return
  const rect = triggerEl.getBoundingClientRect()
  const height = menuEl.offsetHeight
  const spaceBelow = window.innerHeight - rect.bottom
  const spaceAbove = rect.top
  const wantsBottom = props.placement === 'bottom'
  const notEnough = wantsBottom ? spaceBelow < height + 12 : spaceAbove < height + 12
  const otherHasMore = wantsBottom ? spaceAbove > spaceBelow : spaceBelow > spaceAbove
  flipped.value = notEnough && otherHasMore
}

function close(restoreFocus = true): void {
  if (!open.value) return
  open.value = false
  flipped.value = false
  if (restoreFocus) trigger.value?.focus()
}

function choose(option: PickerOption<T>): void {
  if (option.disabled) return
  if (option.value !== props.modelValue) emit('update:modelValue', option.value)
  close()
}

function onFocusOut(event: FocusEvent): void {
  const next = event.relatedTarget as Node | null
  if (next && root.value?.contains(next)) return
  open.value = false
  flipped.value = false
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape' && open.value) {
    event.preventDefault()
    event.stopPropagation()
    close()
    return
  }
  if (!open.value) {
    if ((event.key === 'ArrowDown' || event.key === 'ArrowUp') && !props.disabled) {
      event.preventDefault()
      void toggle()
    }
    return
  }
  if (event.key === 'Tab') {
    open.value = false
    flipped.value = false
    return
  }
  // 明确处理回车/空格：合成按键或部分输入法下，button 的原生激活不一定触发
  if (event.key === 'Enter' || event.key === ' ') {
    const active = document.activeElement as HTMLElement | null
    if (!active || !menu.value?.contains(active)) return
    const option = props.options.find((item) => item.value === active.dataset.value)
    if (!option || option.disabled) return
    event.preventDefault()
    choose(option)
    return
  }
  if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return
  const items = availableItems()
  if (!items.length) return
  event.preventDefault()
  const index = items.indexOf(document.activeElement as HTMLButtonElement)
  const next =
    event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? items.length - 1
        : (index + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length
  items[next]?.focus()
}
</script>

<template>
  <div
    ref="root"
    class="picker-select"
    :class="[
      `variant-${variant}`,
      `placement-${effectivePlacement}`,
      `align-${align}`,
      { 'is-open': open, 'is-stretch': stretch, 'has-icons': hasIcons, 'has-descriptions': hasDescriptions }
    ]"
    @focusout="onFocusOut"
    @keydown="onKeydown"
  >
    <button
      :id="id"
      ref="trigger"
      type="button"
      class="picker-trigger"
      :aria-label="ariaLabel"
      aria-haspopup="menu"
      :aria-expanded="open"
      :aria-controls="open ? menuId : undefined"
      :aria-disabled="disabled"
      :disabled="disabled"
      @click="toggle"
    >
      <Icon v-if="icon" :name="icon" :size="variant === 'field' ? 14 : 11" class="trigger-icon" />
      <span class="picker-value">{{ selected?.label ?? '' }}</span>
      <Icon name="chevron-down" :size="variant === 'field' ? 12 : 10" class="picker-chevron" />
    </button>

    <div
      v-if="open"
      :id="menuId"
      ref="menu"
      class="picker-menu"
      role="menu"
      :aria-label="ariaLabel ?? heading"
    >
      <div v-if="heading" class="picker-heading-row">
        <div class="picker-heading" aria-hidden="true">{{ heading }}</div>
        <slot name="heading-action" />
      </div>
      <button
        v-for="option in options"
        :key="option.value"
        type="button"
        role="menuitemradio"
        tabindex="-1"
        :data-value="option.value"
        :aria-checked="option.value === modelValue"
        :aria-disabled="option.disabled ? 'true' : undefined"
        :title="option.disabled ? option.disabledHint : undefined"
        :class="{ 'is-disabled': option.disabled }"
        @click="choose(option)"
      >
        <Icon v-if="hasIcons" :name="option.icon ?? 'file'" :size="15" class="option-icon" />
        <span class="picker-option-text">
          <span>{{ option.label }}</span>
          <small v-if="option.description">{{ option.description }}</small>
        </span>
        <Icon v-if="option.value === modelValue" name="check" :size="14" class="option-check" />
      </button>
    </div>
  </div>
</template>

<style scoped>
/* 触发器：三种外观共用一套排布 */
.picker-select {
  position: relative;
  display: flex;
  flex-direction: column;
  width: 100%;
  min-width: 0;
}

.picker-select.variant-inline {
  display: inline-flex;
  width: auto;
  max-width: 100%;
}

.picker-trigger {
  display: flex;
  align-items: center;
  gap: 7px;
  width: 100%;
  min-width: 0;
  text-align: left;
}

.trigger-icon,
.picker-chevron {
  flex-shrink: 0;
  color: var(--soft);
}

.picker-value {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 表单字段形态：与 .field input 同高同圆角 */
.variant-field .picker-trigger {
  height: 34px;
  padding: 0 10px;
  border: 1px solid var(--line);
  border-radius: 6px;
  background: var(--page);
  color: var(--text);
  font-size: 12px;
}

.variant-field .picker-trigger:hover,
.variant-field .picker-trigger[aria-expanded='true'] {
  border-color: color-mix(in srgb, var(--accent) 45%, var(--line));
}

.variant-field .picker-trigger[aria-disabled='true'] {
  opacity: 0.6;
  cursor: default;
}

/* 行内形态：嵌在 chip 或正文里的纯文字触发器 */
.variant-inline .picker-trigger {
  gap: 3px;
  min-height: 0;
  padding: 0;
  background: none;
  color: inherit;
  font-size: inherit;
}

.variant-inline .picker-trigger:hover,
.variant-inline .picker-trigger[aria-expanded='true'] {
  color: var(--text);
}

.variant-inline .picker-value {
  flex: 0 1 auto;
  max-width: 120px;
}

.variant-inline .picker-chevron {
  color: inherit;
}

/* 胶囊形态：与 AI 面板底部的模型触发器一致 */
.variant-chip .picker-trigger {
  min-height: 25px;
  padding: 0 8px;
  border-radius: 14px;
  background: var(--side);
  color: var(--soft);
  font-size: 11px;
  white-space: nowrap;
}

.variant-chip .picker-trigger:hover,
.variant-chip .picker-trigger[aria-expanded='true'] {
  background: var(--hover);
  color: var(--text);
}

/* 弹层：与「切换模型」完全一致的圆角、描边、阴影与选项排布 */
.picker-menu {
  position: absolute;
  z-index: 45;
  left: 0;
  width: 276px;
  max-width: calc(100vw - 40px);
  padding: 5px;
  border: 1px solid var(--line);
  border-radius: 13px;
  background: var(--card);
  box-shadow: var(--shadow-strong);
}

.align-end .picker-menu {
  right: 0;
  left: auto;
}

.picker-select.is-stretch .picker-menu {
  width: max(100%, 236px);
  max-width: min(344px, calc(100vw - 40px));
}

.picker-select.variant-inline .picker-menu,
.picker-select.variant-chip .picker-menu {
  width: 276px;
}

.placement-bottom .picker-menu {
  top: calc(100% + 6px);
}

.placement-top .picker-menu {
  bottom: calc(100% + 7px);
}

.picker-heading-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-right: 5px;
}

.picker-heading {
  padding: 6px 9px;
  color: var(--soft);
  font-size: 10px;
}

.picker-menu button {
  display: grid;
  grid-template-columns: 16px minmax(0, 1fr) 14px;
  gap: 8px;
  align-items: start;
  width: 100%;
  padding: 7px 9px;
  border-radius: 8px;
  color: var(--text);
  font-size: 12px;
  text-align: left;
}

.picker-select:not(.has-icons) .picker-menu button {
  grid-template-columns: minmax(0, 1fr) 14px;
}

.picker-select:not(.has-descriptions) .picker-menu button {
  align-items: center;
}

.picker-menu button[aria-checked='true'] {
  background: var(--selection);
}

.picker-menu button:hover,
.picker-menu button:focus-visible {
  background: var(--hover);
}

/* 键盘焦点用内侧细描边，避免全局 2px 外轮廓把卡片弹层撑破 */
.picker-menu button:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--accent) 30%, transparent);
}

.picker-menu button[aria-checked='true']:focus-visible {
  background: var(--selection);
}

.picker-menu button.is-disabled {
  opacity: 0.45;
  cursor: default;
}

.picker-menu button.is-disabled:hover {
  background: transparent;
}

.picker-option-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.picker-option-text > span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.picker-option-text small {
  color: var(--soft);
  font-size: 10px;
  line-height: 1.5;
}

.option-icon {
  margin-top: 1px;
  color: var(--soft);
}

.option-check {
  margin-top: 1px;
  color: var(--text);
}
</style>
