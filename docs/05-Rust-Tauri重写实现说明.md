# Rust / Tauri 2 主进程重写实现说明

版本：v1.0.15（分支 `feat/rust-tauri`） · 更新：2026-12-17 · 对应方案标签：`rust-tauri-tech-plan`

本文说明路线 A「**Tauri 2 重写主进程，保留 Vue + CodeMirror 前端**」在本仓库中的落地结构、契约、已完成范围与后续里程碑。`01`–`04` 文档仍以 Electron 主线为基线；本文件只描述 `feat/rust-tauri` 分支。

## 1. 目标与边界

- **保留**：`src/renderer` 的 Vue 3、Pinia、CodeMirror 6、实时渲染 Widget、Markdown/KaTeX/Mermaid 预览、AI 面板与审阅弹窗，以及 `src/shared` 的纯 TypeScript 逻辑。
- **重写**：Electron 主进程（`src/main`）与 preload 桥接层替换为 `src-tauri` Rust 主进程 + `src/renderer/lib/tauriApi.ts` 适配层。
- **不破坏主线**：`main` 分支的 Electron 版本保持可用，两条构建入口并存，便于对照回归。
- **不静默降级**：尚未接入的能力返回结构化 `AppError`（如 `CAPABILITY_MISSING`），并在第 6 节列出。

## 2. 总体架构

```text
┌────────────────────────────── WebView2 ──────────────────────────────┐
│ src/renderer (Vue 3 + CodeMirror 6 + Pinia)                          │
│   │ window.api.*                                                     │
│   ▼                                                                  │
│ src/renderer/lib/tauriApi.ts                                         │
│   invoke(command, args) / listen("moye://...") / onDragDropEvent     │
└──────────────────────────────┬───────────────────────────────────────┘
                               │ Tauri IPC（capabilities 仅 core:default）
┌──────────────────────────────▼───────────────────────────────────────┐
│ src-tauri (Rust 主进程)                                               │
│  commands/  按领域注册的 #[tauri::command]                            │
│  AppState   设置 / 工作区 / 文稿 / 密钥 / Provider / Agent / 桥        │
│  services   documents、workspace、settings、providers、agent、exports … │
│  events     moye://document-changed 等广播                             │
└───────────────────────────────────────────────────────────────────────┘
```

关键设计：

1. **契约不变**：`src/shared/ipc.ts` 的 `DesktopAPI` 是唯一前端契约；`tauriApi.ts` 完整实现同一形状，前端业务组件几乎不需要改动。
2. **数据形状不变**：Rust 返回的 JSON 使用与 `src/shared/types.ts` 一致的 camelCase 字段（`DocumentSnapshot`、`AppSettings`、`WorkspaceTree` 等），降低迁移风险。
3. **进程边界清晰**：渲染端保持无 Node 能力，所有磁盘、网络、密钥、系统对话框均经 commands 进入 Rust。
4. **命令即用例**：每个 command 只做参数整理与锁内服务调用，复杂逻辑留在服务模块，便于单测。

## 3. Rust 模块地图

| 模块 | 职责 | 对应 Electron 模块 |
| --- | --- | --- |
| `lib.rs` / `main.rs` | 应用启动、单实例、冷启动/第二实例文件队列、示例工作区与上次会话恢复 | `src/main/index.ts`、`app/launch.ts`、`app/demo.ts` |
| `state.rs` | `AppState` 装配全局服务与锁；`LaunchState` 管理外部打开队列 | `IpcContext` / `bootstrap()` |
| `error.rs` | 统一 `AppError` 序列化（code/message/retryable/details） | `shared/errors.ts` + `AppError` |
| `paths.rs` | 用户数据目录及子目录（settings/providers/sessions/changes/themes/…） | `main/utils/paths.ts` |
| `utils.rs` | SHA-256、ID、原子写入、EOL/BOM、真实路径边界、递归复制 | `main/utils/fs.ts` |
| `settings.rs` | 默认设置、嵌套合并、清洗、最近文件/工作区、打开列表 | `main/settings/store.ts` |
| `secrets.rs` | 系统凭据库（keyring）优先 + 编码回退文件 | `main/secrets/service.ts` |
| `documents.rs` | 会话/修订/保存冲突/恢复草稿/图片资源/内联图片 | `main/documents/service.ts` + `session.ts` |
| `workspace.rs` | 多根目录、文件树、文本搜索、重命名/移动/删除、真实路径校验 | `main/workspace/service.ts` |
| `providers.rs` | Provider 配置、能力推断、连接测试、OpenAI 兼容 Chat 调用 | `main/providers/*` |
| `agent.rs` | 任务表、问答型任务、取消标记、事件流、对话历史 | `main/agent/controller.ts`（精简版） |
| `bridge.rs` | 编辑器请求/响应协议（sync/apply/reveal） | `main/bridge.ts` |
| `attachments.rs` / `references.rs` / `styles.rs` / `themes.rs` | 附件、参考材料、风格、主题 | 对应 `main/*/service.ts` |
| `exports.rs` | HTML/Markdown/压缩包/单文件内联、Edge 无头 PDF、Pandoc | `main/exports/service.ts` |
| `commands/*` | 按领域拆分的 Tauri commands 与事件广播 | `main/ipc/index.ts` + `preload/index.ts` |

## 4. IPC 映射

### 4.1 调用方向

| 能力域 | Tauri command 前缀 | 示例 |
| --- | --- | --- |
| 窗口/系统 | `app_*` | `app_window_control`、`app_choose_directory`、`app_renderer_ready` |
| 托盘 | `setup_tray`（Rust） | 显示主窗口、打开本地数据目录、退出；支持关闭拦截与托盘恢复 |
| 更新 | `update_*` | `update_state`、`update_check`（当前返回未接入状态） |
| 文稿 | `documents_*` | `documents_open_dropped`、`documents_update`、`documents_save`、`documents_resolve_conflict` |
| 工作区 | `workspace_*` | `workspace_tree`、`workspace_create_file`、`workspace_rename`、`workspace_search` |
| 设置/模型/风格/主题 | `settings_*`、`providers_*`、`styles_*`、`themes_*` | `settings_update`、`providers_test` |
| 联网 | `web_*` | `web_status`、`web_save_secret` |
| Agent/变更/附件/参考/续写 | `agent_*`、`changes_*`、`attachments_*`、`references_*`、`prediction_*` | `agent_start`、`agent_history` |
| 导出 | `exports_*` | `exports_save_pdf`、`exports_pandoc_convert` |
| 编辑器桥 | `bridge_respond` | 渲染端回传响应 |

参数命名采用 Tauri 默认的 camelCase 对应 Rust snake_case（如 `{ documentId, baseRevision }` ↔ `document_id, base_revision`）。

### 4.2 事件方向

事件名统一定义在 `src-tauri/src/events.rs` 与 `src/renderer/lib/tauriApi.ts`：

| 事件 | 载荷 | 前端使用方 |
| --- | --- | --- |
| `moye://document-changed` | `{ snapshot, origin }` | `documents.applySnapshot` |
| `moye://document-conflict` | `{ conflict }` | `documents.setConflict` |
| `moye://document-opened` | `DocumentSnapshot` | 外部打开激活标签并只读 |
| `moye://settings-changed` | `AppSettings` | `settings` store |
| `moye://workspace-changed` | `{ workspaceId, reason, relativePath }` | 工作区防抖刷新 |
| `moye://agent-event` | `TaskEvent` | `agent.handleEvent` |
| `moye://toast` | `{ message, tone }` | Toast 提示 |
| `moye://close-requested` | 无 | `ClosePrompt` |
| `moye://editor-request` | `EditorRequest` | `EditorHost` 桥接回调 |

## 5. 关键流程

### 5.1 启动与恢复

1. `lib.rs::run()` 解析命令行中的首个 Markdown/文本文件并放入启动队列。
2. `setup` 中定位应用数据目录，创建 `AppPaths` 并确保子目录存在，构造 `AppState`。
3. `bootstrap()` 恢复 `workspaceRoots`/`activeWorkspaceRoot` 与 `openFiles`；首次启动创建示例工作区与默认文稿。
4. 前端初始化完成后调用 `app_renderer_ready`，Rust 投递排队的外部打开请求（`documentOpened`）。
5. 单实例插件收到第二实例参数时唤起主窗口并复用同一队列。

### 5.2 文稿保存与只读

- 编辑器每次输入经 `documents_update` 校验收到的 `baseRevision`；过期请求返回 `REVISION_CONFLICT`，避免静默覆盖。
- `documents_save` 检查磁盘指纹识别冲突，以临时文件 + `fsync` + `rename` 原子写入并按原 EOL/BOM 还原。
- 外部打开与拖入的文稿仍由前端 `TabState.readOnly` 标记为只读，Rust 侧保持同样的快照/保存行为。
- 未保存文稿写入 `sessions/` 恢复草稿，关闭时可恢复/丢弃。

### 5.3 AI 任务

- `agent_start` 读取 Provider 配置、文稿标题与正文上下文，创建任务并立即返回 `taskId`。
- 后台任务调用 OpenAI 兼容 `/chat/completions`，依次广播 `started → phase → text_delta → completed`（失败为 `failed`）。
- 历史写入 `agent-history.json`；`agent_cancel` 通过取消标记阻止结果回写与事件推送。
- 后续里程碑将拆出逐 token 流式解析、工具调用、提案审阅与多文件事务。

### 5.4 拖放

- Tauri 默认接管 WebView 文件拖放，不产生带本地路径的 HTML5 `File`。
- `installTauriDragBridge()` 订阅 `getCurrentWebview().onDragDropEvent()` 并派发 `moye:tauri-drop`；`CenterPanel.vue` 判断落点是否在标签栏内，调用 `documents_open_dropped` 打开并只读；`LeftPanel.vue` 判断落点是否在文件区，把拖入的文件夹追加为工作目录。
- 窗口拖拽使用 Tauri 原生 `data-tauri-drag-region="deep"` 标记（标题栏与编辑工具栏），Tauri 运行时下 `TopBar.vue` 跳过多余的自定义双击最大化，避免与原生行为叠加。

## 6. 功能对照

| 能力 | 状态 | 备注 |
| --- | --- | --- |
| 设置、路径、密钥、文稿、工作区核心链路 | 已完成 | 包含单测覆盖的 EOL/BOM/冲突/路径边界 |
| 图片插入与资源目录、内联图片 | 已完成 | PNG/JPEG/WebP/GIF 头嗅探 |
| 导出 HTML/Markdown/ZIP/单文件内联 | 已完成 | Edge/Chromium 无头打印 PDF |
| Pandoc 导入/导出 | 已完成 | 依赖本机 `pandoc` |
| 问答型 Agent + 历史 | 已完成（基础） | 整段回复，非逐 token |
| Provider 配置/测试 | 已完成 | mock 与 OpenAI 兼容 |
| 附件缓存、文本参考材料、风格、内置主题 | 已完成 | 参考材料暂支持 md/txt |
| 工具调用 / 提案审阅 / 事务 / 恢复 | 待实现 | 返回 `CAPABILITY_MISSING` / 空列表 |
| 光标续写 | 待实现 | 返回 `null` |
| 联网搜索/抓取、PDF/DOCX 解析 | 待实现 | 返回明确错误 |
| 图片剪贴板、文件关联图标、自动更新 | 待实现 | 已保留接口与设置字段；托盘已完成 |
| 工作区实时监听、外部变更检测 | 待实现 | 当前依赖显式刷新与保存时冲突检测 |

## 7. 验证

- `npm run typecheck`：通过（Node + Web）。
- `npm test`：19 个测试文件、128 项测试通过。
- `npm run build:web`：Vite 渲染端构建成功，产物位于 `out/renderer`。
- `cargo check`：Rust 主进程检查通过（零警告）。
- `cargo test --lib`：14 项 Rust 纯逻辑测试通过（路径/EOL/设置/冲突/参考/导出引用等）。

> 说明：本分支的 Rust 检查在本机使用 `x86_64-pc-windows-gnu` 工具链完成；正式 Windows 发布建议使用 Tauri 官方推荐的 MSVC 工具链与 WebView2 Runtime。未在本环境完成安装包构建与窗口级端到端测试。

## 8. 后续路线

1. **Agent 完整化**：逐 token SSE、工具调用协议、上下文/参考融合、取消与重试；
2. **变更事务**：移植 `changes/engine` 区间算法并建立与 TS 版的黄金用例对照；
3. **工作区监听**：`notify` 监听 + 防抖广播 + 文稿外部变更检查；
4. **系统集成**：自动更新签名通道、文件关联图标、图片剪贴板；
5. **参考材料**：PDF（pdfium/lopdf）、DOCX/XLSX/PPTX 提取、网页抓取与浏览器渲染；
6. **发布**：`tauri build` 安装包、增量更新与端到端回归。

## 9. 变更文件索引

- 新增：`src-tauri/`（Cargo 工程、配置、图标、Rust 源码）、`src/renderer/lib/tauriApi.ts`、`vite.tauri.config.ts`、本文件、`src-tauri/README.md`。
- 修改：`src/renderer/main.ts`（Tauri 适配层安装）、`src/renderer/shell/CenterPanel.vue`（Tauri 拖放桥与只读打开复用）、`package.json` / `package-lock.json`（Tauri 依赖与脚本）、`tsconfig.node.json`（包含 Vite 配置）、`README.md`（分支说明）。
- 主线保留：`src/main/`、`src/preload/`、`electron-builder.yml`、Electron 构建脚本不做破坏性修改。
