<script setup lang="ts">
/**
 * 联网与搜索设置：打开总开关、选择检索服务、保存密钥并测试连通性。
 * 密钥只交给主进程安全存储，界面不回显；检索能力默认关闭，由用户显式开启。
 */
import { computed, onMounted, ref } from 'vue'
import type { WebSearchProvider, WebSearchResponse, WebStatusView } from '@shared/types'
import { useSettingsStore } from '../stores/settings'
import { useUiStore } from '../stores/ui'
import Icon from '../components/Icon.vue'
import PickerSelect from '../components/PickerSelect.vue'
import type { PickerOption } from '../components/picker'

const settings = useSettingsStore()
const ui = useUiStore()

const status = ref<WebStatusView | null>(null)
const secret = ref('')
const savingSecret = ref(false)
const testing = ref(false)
const testResult = ref<WebSearchResponse | null>(null)
const testError = ref('')

const web = computed(() => settings.settings.web)

/** 搜索服务选项：主标题保持短，差异放到副标题说明 */
const providerOptions: Array<PickerOption<WebSearchProvider>> = [
  { value: 'tavily', label: 'Tavily', description: '海外站点覆盖好，有免费额度', icon: 'globe' },
  { value: 'yuanbao', label: '元宝搜索', description: '中文站点与腾讯生态内容更全', icon: 'search' },
  { value: 'bocha', label: '博查 Bocha', description: '中文内容与国内站点更全', icon: 'search' },
  { value: 'searxng', label: 'SearXNG', description: '自建实例，无需密钥', icon: 'server' }
]

const providerHint = computed(() => {
  if (web.value.provider === 'searxng') {
    return '填写自建实例地址，可用 http://localhost:8080。实例需开启 JSON 输出：settings.yml 的 search.formats 中加入 json。'
  }
  if (web.value.provider === 'yuanbao') {
    return '在腾讯云元宝搜索控制台创建「服务 API Key」，极速版 14 元/千次，每月有免费额度。'
  }
  if (web.value.provider === 'bocha') {
    return '在 open.bochaai.com 申请密钥；默认请求 api.bochaai.com/v1/web-search。'
  }
  return '在 tavily.com 申请 API Key；默认请求 api.tavily.com/search，免费额度通常够日常写作。'
})

const needSecret = computed(() => web.value.provider !== 'searxng')

const statusText = computed(() => {
  const info = status.value
  if (!info) return '正在读取配置…'
  if (!info.enabled) return '联网已关闭：模型看不到检索工具'
  if (!info.ready) {
    return info.provider === 'searxng'
      ? '已开启，填入 SearXNG 实例地址后即可检索'
      : '已开启，填入搜索密钥后即可检索'
  }
  if (!info.allowFetch) return '联网已就绪：仅可检索，正文抓取已关闭'
  if (!info.allowBrowser) return '联网已就绪：可检索并抓取正文，浏览器渲染已关闭'
  return '联网已就绪：可检索、抓取正文，并渲染脚本页面'
})

async function refreshStatus(): Promise<void> {
  status.value = await window.api.web.status().catch(() => null)
}

async function patch(next: Partial<typeof web.value>): Promise<void> {
  await settings.update({ web: next })
  await refreshStatus()
}

async function saveSecret(): Promise<void> {
  const value = secret.value.trim()
  if (!value) return
  savingSecret.value = true
  try {
    status.value = await window.api.web.saveSecret(value)
    secret.value = ''
    ui.toast('搜索密钥已保存', 'success')
  } catch (error) {
    ui.toast((error as Error).message || '密钥保存失败', 'error')
  } finally {
    savingSecret.value = false
  }
}

async function clearSecret(): Promise<void> {
  try {
    status.value = await window.api.web.clearSecret()
    ui.toast('搜索密钥已清除', 'success')
  } catch (error) {
    ui.toast((error as Error).message || '清除失败', 'error')
  }
}

async function runTest(): Promise<void> {
  testing.value = true
  testError.value = ''
  testResult.value = null
  try {
    testResult.value = await window.api.web.test('今天的科技新闻')
  } catch (error) {
    testError.value = (error as Error).message || '检索失败'
  } finally {
    testing.value = false
  }
}

onMounted(() => {
  void refreshStatus()
})
</script>

<template>
  <div class="modal-backdrop" @click.self="ui.modal = null">
    <section class="modal wide" role="dialog" aria-modal="true" aria-label="联网与搜索">
      <div class="modal-title">
        <div>
          <span class="eyebrow">WEB ACCESS</span>
          <h2>让助手查询公开网页</h2>
          <p>填好搜索密钥即可生效；助手会检索公开内容、抓取正文并纳入脚注引用。随时可以关掉。</p>
        </div>
        <button class="iconbtn" aria-label="关闭" @click="ui.modal = null">
          <Icon name="x" :size="15" />
        </button>
      </div>

      <div class="web-status" :class="{ ready: status?.ready }">
        <span class="dot" />
        <span>{{ statusText }}</span>
        <button class="textbtn" :disabled="testing || !status?.ready" @click="runTest">
          {{ testing ? '检索中…' : '测试检索' }}
        </button>
      </div>

      <div class="settings-label">检索配置<span>{{ providerHint }}</span></div>

      <div class="field-row">
        <div class="field">
          <label for="web-provider">搜索服务</label>
          <PickerSelect
            id="web-provider"
            :model-value="web.provider"
            heading="搜索服务"
            :options="providerOptions"
            @update:model-value="patch({ provider: $event })"
          />
        </div>
        <div class="field">
          <label>单次返回条数</label>
          <input
            :value="web.maxResults"
            type="number"
            min="1"
            max="10"
            @change="patch({ maxResults: Number(($event.target as HTMLInputElement).value) })"
          />
          <span class="hint">条数越多，模型上下文占用越大。</span>
        </div>
      </div>

      <div v-if="needSecret" class="field">
        <label>搜索密钥</label>
        <div class="secret-row">
          <input
            v-model="secret"
            type="password"
            autocomplete="off"
            :placeholder="status?.hasSecret ? '已保存，留空表示不修改' : '填写搜索服务提供的密钥'"
          />
          <button class="darkbtn" :disabled="savingSecret || !secret.trim()" @click="saveSecret">
            {{ savingSecret ? '保存中…' : '保存' }}
          </button>
          <button v-if="status?.hasSecret" class="textbtn" @click="clearSecret">清除</button>
        </div>
        <span class="hint">密钥由主进程加密保存，不写入设置文件，也不会回显到界面。</span>
      </div>

      <div class="field">
        <label>SearXNG 实例地址</label>
        <input
          :value="web.endpoint"
          type="text"
          placeholder="https://searx.example.com"
          @change="patch({ endpoint: ($event.target as HTMLInputElement).value })"
        />
        <span class="hint">
          留空时使用服务默认地址；自建实例或走代理时在此填写。这里允许本机与局域网地址，因为它由你手动填写、模型无法指定。
        </span>
      </div>

      <div class="field">
        <label>开关</label>
        <div class="switch-list">
          <label class="checkbox">
            <input
              :checked="web.enabled"
              type="checkbox"
              @change="patch({ enabled: ($event.target as HTMLInputElement).checked })"
            />
            允许助手联网检索<span class="inline-hint">关闭后联网工具不会出现在模型的工具清单里</span>
          </label>
          <label class="checkbox">
            <input
              :checked="web.allowFetch"
              type="checkbox"
              @change="patch({ allowFetch: ($event.target as HTMLInputElement).checked })"
            />
            允许抓取网页正文<span class="inline-hint">关闭后只能用搜索摘要，不能引用原文</span>
          </label>
          <label class="checkbox">
            <input
              :checked="web.allowBrowser"
              type="checkbox"
              @change="patch({ allowBrowser: ($event.target as HTMLInputElement).checked })"
            />
            允许浏览器渲染页面<span class="inline-hint">用于需要脚本执行的站点；慢，仅在普通抓取失败时使用</span>
          </label>
        </div>
      </div>

      <div class="field">
        <label>单任务调用上限</label>
        <input
          :value="web.maxCallsPerTask"
          type="number"
          min="1"
          max="24"
          @change="patch({ maxCallsPerTask: Number(($event.target as HTMLInputElement).value) })"
        />
        <span class="hint">一次任务里最多发起多少次检索与抓取，防止工具循环失控。</span>
      </div>

      <div v-if="testError" class="test-result bad">{{ testError }}</div>
      <div v-else-if="testResult" class="test-block">
        <div class="test-result">
          {{ testResult.provider }} · {{ testResult.results.length }} 条 · {{ testResult.elapsedMs }}ms
        </div>
        <ol class="hit-list">
          <li v-for="hit in testResult.results" :key="hit.url">
            <b>{{ hit.title }}</b>
            <span>{{ hit.url }}</span>
          </li>
        </ol>
      </div>

      <div class="web-note">
        <Icon name="shield" :size="14" />
        <span>
          抓取只读取公网 http/https 页面，不携带 Cookie 或登录态，不执行页面脚本，单页上限 2MB。需要登录或依赖脚本渲染的页面会失败。
        </span>
      </div>
    </section>
  </div>
</template>

<style scoped>
.web-status {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 18px 0 4px;
  padding: 9px 12px;
  border: 1px solid var(--line);
  border-radius: 8px;
  font-size: 11.5px;
  color: var(--muted);
  background: var(--page);
}

.web-status.ready {
  color: color-mix(in srgb, var(--accent) 70%, var(--soft));
  border-color: color-mix(in srgb, var(--accent) 30%, var(--line));
}

.web-status .dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--line);
  flex: none;
}

.web-status.ready .dot {
  background: var(--accent);
}

.web-status .textbtn {
  margin-left: auto;
}

.secret-row {
  display: flex;
  align-items: center;
  gap: 8px;
}

.secret-row input {
  flex: 1;
  min-width: 0;
}

.switch-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 2px 0 4px;
}

.inline-hint {
  display: block;
  margin-top: 2px;
  font-size: 10px;
  color: var(--muted);
}

.test-result {
  margin-top: 10px;
  font-size: 10.5px;
  color: color-mix(in srgb, var(--accent) 70%, var(--soft));
  line-height: 1.6;
}

.test-result.bad {
  color: #9a4a38;
}

.hit-list {
  margin: 4px 0 0;
  padding-left: 16px;
  font-size: 11px;
  color: var(--muted);
}

.hit-list li {
  margin-bottom: 6px;
}

.hit-list b {
  display: block;
  font-weight: 500;
  color: var(--soft);
}

.hit-list span {
  color: var(--muted);
  word-break: break-all;
}

.web-note {
  display: flex;
  gap: 8px;
  align-items: flex-start;
  margin-top: 20px;
  padding-top: 14px;
  border-top: 1px solid var(--line);
  font-size: 10px;
  line-height: 1.7;
  color: var(--muted);
}

.web-note svg {
  margin-top: 2px;
  flex: none;
}
</style>
