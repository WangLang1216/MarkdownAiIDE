<script setup lang="ts">
/**
 * 左侧栏：元素面板，支持点击与拖入正文。
 */
import { computed, ref } from 'vue'
import { useUiStore } from '../stores/ui'
import { useDocumentsStore } from '../stores/documents'
import {
  ELEMENT_SNIPPETS,
  EXTENDED_SNIPPETS,
  MODULE_SNIPPETS,
  importedTemplates,
  importContentTemplate,
  deleteContentTemplate
} from '../editor/snippets'
import { editorApi } from '../lib/editorApi'
import { insertImageElement } from '../lib/actions'
import { snippetGlyph, snippetIcon } from '../editor/elementBadges'
import Icon from '../components/Icon.vue'

const ui = useUiStore()
const documents = useDocumentsStore()

/** 专注模式只保留元素区，不显示普通页签栏 */
const props = defineProps<{ focus?: boolean }>()

/** 收缩态：左侧栏只剩一条图标轨；专注模式不参与收缩 */
const railMode = computed(() => ui.leftCollapsed && !props.focus)

/** 点击图标轨上的元素页签：展开侧栏 */
function expandFromRail(): void {
  ui.setLeftCollapsed(false)
}

const templateInput = ref<HTMLInputElement | null>(null)

async function importTemplates(event: Event): Promise<void> {
  const input = event.target as HTMLInputElement
  for (const file of Array.from(input.files ?? [])) {
    try {
      if (file.size > 512 * 1024) throw new Error('模板大小上限为 512 KB。')
      const text = await file.text()
      if (!text.trim()) throw new Error('模板为空。')
      importContentTemplate(file.name.replace(/\.(md|markdown|txt)$/i, ''), text)
      if (moduleCollapsed.value) toggleModules()
    } catch (error) {
      ui.toast((error as Error).message || '模板导入失败', 'error')
    }
  }
  input.value = ''
}

function removeTemplate(id: string): void {
  try {
    deleteContentTemplate(id)
  } catch (error) {
    ui.toast((error as Error).message || '删除模板失败', 'error')
  }
}

const ELEMENT_ORDER_KEY = 'moye.elementOrder'
const EXTENDED_ORDER_KEY = 'moye.extendedOrder'
const MODULE_ORDER_KEY = 'moye.moduleOrder'

/** 只接受已知 id，新版本新增的元素自动追加到末尾 */
function readOrder(key: string, fallback: string[]): string[] {
  try {
    const raw = window.localStorage.getItem(key)
    if (!raw) return fallback
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return fallback
    const ids = parsed.filter((id): id is string => typeof id === 'string' && fallback.includes(id))
    return [...ids, ...fallback.filter((id) => !ids.includes(id))]
  } catch {
    return fallback
  }
}

const elementOrder = ref(
  readOrder(
    ELEMENT_ORDER_KEY,
    ELEMENT_SNIPPETS.map((item) => item.id)
  )
)
const extendedOrder = ref(
  readOrder(
    EXTENDED_ORDER_KEY,
    EXTENDED_SNIPPETS.map((item) => item.id)
  )
)
const moduleOrder = ref(
  readOrder(
    MODULE_ORDER_KEY,
    MODULE_SNIPPETS.map((item) => item.id)
  )
)
const headingCollapsed = ref(window.localStorage.getItem('moye.elementsCollapsed') === '1')
// 扩展元素默认收起：使用新键，避免沿用旧版“展开”的历史状态
const EXTENDED_COLLAPSED_KEY = 'moye.extendedCollapsedV3'
const extendedCollapsed = ref(window.localStorage.getItem(EXTENDED_COLLAPSED_KEY) === '1')
const MODULE_COLLAPSED_KEY = 'moye.modulesCollapsedV2'
const moduleCollapsed = ref(window.localStorage.getItem(MODULE_COLLAPSED_KEY) !== '0')
const reorder = ref<{ id: string; target: string | null } | null>(null)

const orderedElements = computed(() =>
  elementOrder.value
    .map((id) => ELEMENT_SNIPPETS.find((item) => item.id === id))
    .filter((item): item is (typeof ELEMENT_SNIPPETS)[number] => Boolean(item))
)
const orderedExtended = computed(() =>
  extendedOrder.value
    .map((id) => EXTENDED_SNIPPETS.find((item) => item.id === id))
    .filter((item): item is (typeof EXTENDED_SNIPPETS)[number] => Boolean(item))
)
const orderedModules = computed(() =>
  moduleOrder.value
    .map((id) => MODULE_SNIPPETS.find((item) => item.id === id))
    .filter((item): item is (typeof MODULE_SNIPPETS)[number] => Boolean(item))
    .concat(importedTemplates.value)
)

function insert(id: string): void {
  if (!documents.activeId) {
    ui.toast('先打开一个文稿，再插入元素', 'warning')
    return
  }
  if (ui.locked) {
    ui.toast('文稿已锁定，解锁后再插入元素', 'warning')
    return
  }
  if (id === 'image') {
    void insertImageElement()
    return
  }
  editorApi.current?.insertSnippet(id)
  // 点击会把焦点留在按钮上，下一帧把焦点交还编辑器，选中状态才会显示
  window.requestAnimationFrame(() => editorApi.current?.focus())
}

function toggleHeading(): void {
  headingCollapsed.value = !headingCollapsed.value
  window.localStorage.setItem('moye.elementsCollapsed', headingCollapsed.value ? '1' : '0')
}

function toggleExtended(): void {
  extendedCollapsed.value = !extendedCollapsed.value
  window.localStorage.setItem(EXTENDED_COLLAPSED_KEY, extendedCollapsed.value ? '1' : '0')
}

function toggleModules(): void {
  moduleCollapsed.value = !moduleCollapsed.value
  window.localStorage.setItem(MODULE_COLLAPSED_KEY, moduleCollapsed.value ? '1' : '0')
}

function startDrag(event: DragEvent, id: string): void {
  event.dataTransfer?.setData('text/plain', id)
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'copy'
}

/** 拖动排序：只写入专用类型，避免被编辑器当成元素插入 */
function startReorder(event: DragEvent, id: string): void {
  reorder.value = { id, target: null }
  event.dataTransfer?.setData('application/x-mdide-element', id)
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move'
}

function onReorderOver(id: string): void {
  if (reorder.value && reorder.value.id !== id) reorder.value.target = id
}

function moveInOrder(listRef: typeof elementOrder, key: string, source: string, target: string): void {
  const list = [...listRef.value]
  const from = list.indexOf(source)
  const to = list.indexOf(target)
  if (from < 0 || to < 0) return
  list.splice(from, 1)
  // 向下拖时插入到目标之后，向上拖时插入到目标之前
  list.splice(to, 0, source)
  listRef.value = list
  window.localStorage.setItem(key, JSON.stringify(list))
}

function finishReorder(targetId: string, kind: 'element' | 'extended' | 'module' = 'element'): void {
  const source = reorder.value?.id
  reorder.value = null
  if (!source || source === targetId) return
  if (kind === 'element') moveInOrder(elementOrder, ELEMENT_ORDER_KEY, source, targetId)
  else if (kind === 'extended') moveInOrder(extendedOrder, EXTENDED_ORDER_KEY, source, targetId)
  else moveInOrder(moduleOrder, MODULE_ORDER_KEY, source, targetId)
}

function endReorder(): void {
  reorder.value = null
}
</script>

<template>
  <aside class="left-panel" :class="{ rail: railMode }">
    <template v-if="railMode">
      <button
        class="rail-btn rail-expand"
        title="展开侧栏"
        aria-label="展开侧栏"
        @click="ui.setLeftCollapsed(false)"
      >
        <Icon name="right" :size="15" />
      </button>
      <span class="rail-line" />
      <button class="rail-btn active" title="元素" aria-label="元素" @click="expandFromRail">
        <Icon name="blocks" :size="16" />
      </button>
    </template>

    <div v-if="!focus && !railMode" class="panel-top">
      <span class="panel-title"><Icon name="blocks" :size="15" />元素</span>
      <button
        class="panel-collapse"
        title="收起侧栏"
        aria-label="收起侧栏"
        @click="ui.setLeftCollapsed(true)"
      >
        <Icon name="left" :size="14" />
      </button>
    </div>

    <!-- 专注模式没有页签栏：留一行标题 + 隐藏按钮，正文可以完全铺开 -->
    <div v-if="focus && !railMode" class="panel-top focus-panel-top">
      <span class="focus-panel-title"><Icon name="blocks" :size="14" />元素</span>
      <button
        class="panel-collapse"
        title="隐藏元素区"
        aria-label="隐藏元素区"
        @click="ui.setFocusLeftHidden(true)"
      >
        <Icon name="x" :size="13" />
      </button>
    </div>

    <section v-if="!railMode">
      <div class="side-heading collapsible">
        <button
          class="heading-toggle"
          :aria-expanded="!headingCollapsed"
          aria-controls="element-grid"
          @click="toggleHeading"
        >
          <Icon :name="headingCollapsed ? 'right' : 'down'" :size="10" />
          基础元素
        </button>
        <span>拖放或点击插入</span>
      </div>
      <div v-show="!headingCollapsed" id="element-grid" class="element-grid">
        <div
          v-for="item in orderedElements"
          :key="item.id"
          class="element-cell"
          :class="{ 'drop-target': reorder?.target === item.id, sorting: reorder?.id === item.id }"
          draggable="true"
          @dragstart="startDrag($event, item.id)"
          @dragend="endReorder"
          @dragover.prevent="onReorderOver(item.id)"
          @drop.prevent.stop="finishReorder(item.id)"
        >
          <button
            class="element-tile"
            :aria-label="`插入${item.label}`"
            :title="`点击或拖动插入${item.label}`"
            @click="insert(item.id)"
          >
            <span v-if="snippetGlyph(item)" class="glyph">{{ snippetGlyph(item) }}</span>
            <Icon v-else :name="snippetIcon(item)" :size="15" />
            <span class="label">{{ item.label }}</span>
          </button>
          <span
            class="reorder-grip"
            draggable="true"
            title="拖动调整顺序"
            aria-label="拖动调整顺序"
            @dragstart.stop="startReorder($event, item.id)"
            @click.stop
            >⠿</span
          >
        </div>
      </div>

      <div class="side-heading section-space collapsible">
        <button
          class="heading-toggle"
          :aria-expanded="!extendedCollapsed"
          aria-controls="extended-list"
          @click="toggleExtended"
        >
          <Icon :name="extendedCollapsed ? 'right' : 'down'" :size="10" />
          扩展元素
        </button>
      </div>
      <div v-show="!extendedCollapsed" id="extended-list" class="element-grid">
        <div
          v-for="item in orderedExtended"
          :key="item.id"
          class="element-cell"
          :class="{ 'drop-target': reorder?.target === item.id, sorting: reorder?.id === item.id }"
          @dragover.prevent="onReorderOver(item.id)"
          @drop.prevent.stop="finishReorder(item.id, 'extended')"
        >
          <button
            class="element-tile"
            draggable="true"
            :title="`点击或拖动插入${item.label}`"
            @click="insert(item.id)"
            @dragstart="startDrag($event, item.id)"
            @dragend="endReorder"
          >
            <span v-if="snippetGlyph(item)" class="glyph">{{ snippetGlyph(item) }}</span>
            <Icon v-else :name="snippetIcon(item)" :size="15" />
            <span class="label">{{ item.label }}</span>
          </button>
          <span
            class="reorder-grip"
            draggable="true"
            title="拖动调整顺序"
            aria-label="拖动调整顺序"
            @dragstart.stop="startReorder($event, item.id)"
            @click.stop
            >⠿</span
          >
        </div>
      </div>

      <div class="side-heading section-space collapsible">
        <button
          class="heading-toggle"
          :aria-expanded="!moduleCollapsed"
          aria-controls="module-list"
          @click="toggleModules"
        >
          <Icon :name="moduleCollapsed ? 'right' : 'down'" :size="10" />
          内容模板
        </button>
        <button class="textbtn" @click="templateInput?.click()">导入模板</button>
        <input
          ref="templateInput"
          type="file"
          accept=".md,.markdown,.txt"
          multiple
          hidden
          @change="importTemplates"
        />
      </div>
      <div v-show="!moduleCollapsed" id="module-list" class="module-list">
        <div
          v-for="item in orderedModules"
          :key="item.id"
          class="module-cell"
          :class="{ 'drop-target': reorder?.target === item.id, sorting: reorder?.id === item.id }"
          @dragover.prevent="onReorderOver(item.id)"
          @drop.prevent.stop="finishReorder(item.id, 'module')"
        >
          <button
            class="module-button"
            draggable="true"
            :title="`点击或拖动插入${item.label}`"
            @click="insert(item.id)"
            @dragstart="startDrag($event, item.id)"
            @dragend="endReorder"
          >
            <span class="module-icon">
              <span v-if="item.id === 'math'" class="math-icon">ƒ</span>
              <Icon v-else :name="item.icon ?? (item.id === 'mermaid' ? 'workflow' : 'file')" :size="15" />
            </span>
            <span
              >{{ item.label }}<small>{{ item.description }}</small></span
            >
          </button>
          <button
            v-if="item.id.startsWith('imported-')"
            type="button"
            class="template-delete iconbtn"
            :aria-label="'删除模板 ' + item.label"
            @click.stop="removeTemplate(item.id)"
          >
            <Icon name="x" :size="12" />
          </button>
          <span
            v-else
            class="reorder-grip"
            draggable="true"
            title="拖动调整顺序"
            aria-label="拖动调整顺序"
            @dragstart.stop="startReorder($event, item.id)"
            @click.stop
            >⠿</span
          >
        </div>
      </div>
    </section>

    <div v-if="!railMode" class="left-footer">
      <button @click="ui.modal = 'providers'"><Icon name="sparkles" :size="14" />模型服务</button>
      <button @click="ui.modal = 'appearance'"><Icon name="settings" :size="14" />偏好设置</button>
    </div>
  </aside>
</template>

<style scoped>
.panel-title {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  flex: 1;
  min-width: 0;
  height: 32px;
  font-size: 12px;
  font-weight: 600;
  color: var(--soft);
}

.panel-title svg {
  width: 15px;
  height: 15px;
}

/* 专注模式的元素区标题行：高度与页签栏接近，右侧是隐藏按钮 */
.focus-panel-top {
  flex: none;
  height: 32px;
  margin-bottom: 2px;
}

.focus-panel-title {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex: 1;
  min-width: 0;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--soft);
}

.template-delete {
  position: absolute;
  right: 4px;
  top: 4px;
  width: 22px;
  height: 22px;
}
</style>
