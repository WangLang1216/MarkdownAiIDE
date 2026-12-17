# Rust / Tauri 2 主进程重写实现说明

版本：v2.0.0（分支 `feat/rust-tauri`，默认分支） · 更新：2026-12-17 · 对应方案标签：`rust-tauri-tech-plan`

本文说明路线 A「**Tauri 2 重写主进程，保留 Vue + CodeMirror 前端**」在本仓库中的落地结构、契约、关键流程与功能对齐情况。`01`–`04` 文档仍以 Electron 主线为基线；本文件只描述 `feat/rust-tauri` 分支。

## 1. 目标与边界

- **保留**：`src/renderer` 的 Vue 3、Pinia、CodeMirror 6、实时渲染 Widget、Markdown/KaTeX/Mermaid 预览、AI 面板与审阅弹窗，以及 `src/shared` 的纯 TypeScript 逻辑。
- **重写**：Electron 主进程（`src/main`）与 preload 桥接层替换为 `src-tauri` Rust 主进程 + `src/renderer/lib/tauriApi.ts` 适配层。
- **保留稳定基线**：`main` 分支的 Electron 版本保持可用，两条构建入口并存，便于对照回归。
- **不静默降级**：无法处理的输入（加密 PDF、扫描件、无浏览器、网络失败等）返回结构化 `AppError`（含稳定错误码），不做静默丢弃或猜测。
- **契约同构**：事件与命令载荷与 `src/shared/types.ts` / `src/shared/ipc.ts` 保持一致，前端业务组件尽量不改动。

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
│  Runtime    共享 Arc 服务句柄（settings/documents/workspace/cache …）  │
│  services   agent、changes、prediction、web、references、themes …     │
│  background watcher（notify）、updater（GitHub Releases）             │
│  events     moye://document-changed 等广播                             │
└───────────────────────────────────────────────────────────────────────┘
```

关键设计：

1. **契约不变**：`DesktopAPI` 是唯一前端契约；`tauriApi.ts` 完整实现同一形状，前端 109 个调用命令与 Rust 注册表一一对应。
2. **数据形状不变**：Rust 返回 JSON 使用与 `src/shared/types.ts` 一致的 camelCase 字段（`DocumentSnapshot`、`AppSettings`、`ReviewData`、`TaskEvent` 等）。
3. **偏移语义不变**：所有选区、章节、提案编辑使用 UTF-16 代码单元偏移（与 CodeMirror / JS 字符串一致），由 `markdown.rs` 统一换算 UTF-8 字节，避免 CJK 与代理对错位。
4. **锁内不做阻塞**：服务以 `Arc<Mutex<…>>` 共享，同步临界区只读写内存，文件与网络操作在锁外执行；异步流程通过 `Runtime` 克隆句柄访问。
5. **模型输出不被信任**：Agent 仅能调用读取、检索与 `propose_changes`；提案在冻结、审阅、应用三处重复校验摘要、版本、范围与参考材料指纹。

## 3. Rust 模块地图

| 模块 | 职责 | 对应 Electron 模块 |
| --- | --- | --- |
| `lib.rs` / `main.rs` | 应用启动、单实例、托盘、冷启动/第二实例文件队列、示例工作区与启动检查更新 | `src/main/index.ts`、`app/launch.ts`、`app/demo.ts` |
| `state.rs` / `runtime.rs` | `AppState` 装配、`Runtime` 共享句柄、文稿缓冲同步与事件广播 | `IpcContext` / `bootstrap()` |
| `error.rs` | 统一 `AppError`（code/message/retryable/details） | `shared/errors.ts` |
| `paths.rs` / `utils.rs` | 数据目录、SHA-256、原子写入、EOL/BOM、路径边界校验 | `main/utils/paths.ts`、`fs.ts` |
| `settings.rs` / `secrets.rs` | 设置默认值、合并、持久化；系统凭据库密钥存储 | `main/settings/store.ts`、`secrets/service.ts` |
| `documents.rs` | 会话/修订/保存冲突/恢复草稿/图片资产 | `main/documents/*` |
| `workspace.rs` | 多根目录、文件树、搜索、重命名/移动/删除、真实路径校验 | `main/workspace/service.ts` |
| `markdown.rs` | UTF-16 偏移工具、标题大纲、GFM 表格渲染校验、插入/替换规划、重叠检测、风险与体量评估、行级差异 | `shared/markdown/*`、`shared/diff.ts`、`changes/engine.ts` |
| `changes.rs` | 提案冻结、审阅差异、事务应用、备份、比较恢复与账本持久化 | `main/changes/service.ts`、`engine.ts` |
| `bridge.rs` | 编辑器请求/响应协议（sync/apply/reveal） | `main/bridge.ts` |
| `providers.rs` | Provider 配置与连接测试；OpenAI 兼容 SSE 流式对话、工具调用增量聚合、非流式回退、mock 演示 | `main/providers/*` |
| `agent.rs` | 任务循环、工具定义与执行、澄清问答、上下文融合、自动应用、历史与取消 | `main/agent/controller.ts`、`tools.ts`、`prompts.ts` |
| `prediction.rs` | 续写请求、限频、单在途取消、指纹缓存、输出清理 | `main/prediction/service.ts` |
| `web.rs` | Tavily/博查/SearXNG/元宝检索、正文提取、公网地址校验、无头浏览器渲染 | `main/agent/web.ts`、`references/web.ts`、`browser.ts` |
| `references.rs` | 多格式解析（Markdown/文本/HTML/PDF/DOCX/PPTX/XLSX/ODT 等）、章节切片、上下文预算、脚注编译、摘要 | `main/references/service.ts`、`office.ts` |
| `attachments.rs` / `styles.rs` | 附件缓存、视觉 data URL；风格预设与描述/摘要 | 对应 `main/*/service.ts` |
| `themes.rs` | 内置主题、导入 Typora CSS、资源内联、选择器隔离、兼容性报告 | `main/themes/service.ts`、`shared/theme/scoping.ts` |
| `fileicon.rs` | `.md` 文件图标切换（HKCU ProgID DefaultIcon + 外壳通知） | `main/app/fileIcon.ts` |
| `watcher.rs` | 工作区 `notify` 递归监听、节流广播、文稿外部变更检测 | `main/index.ts` 的 chokidar 监听 |
| `updater.rs` | GitHub Releases 检查、下载进度、启动安装 | `main/app/updates.ts` |
| `exports.rs` | HTML/Markdown/ZIP/单文件内联、Edge 无头 PDF、Pandoc | `main/exports/service.ts` |
| `commands/*` | 按领域拆分的 Tauri commands | `main/ipc/index.ts` + `preload/index.ts` |

## 4. IPC 映射

### 4.1 调用方向

| 能力域 | Tauri command 前缀 | 示例 |
| --- | --- | --- |
| 窗口/系统 | `app_*` | `app_window_control`、`app_choose_directory`、`app_write_clipboard_image`、`app_apply_file_icon` |
| 更新 | `update_*` | `update_state`、`update_check`、`update_download`、`update_install` |
| 文稿 | `documents_*` | `documents_open_dropped`、`documents_update`、`documents_save`、`documents_resolve_conflict` |
| 工作区 | `workspace_*` | `workspace_tree`、`workspace_create_file`、`workspace_rename`、`workspace_search` |
| 设置/模型/风格/主题 | `settings_*`、`providers_*`、`styles_*`、`themes_*` | `settings_update`、`providers_test`、`themes_import` |
| 联网 | `web_*` | `web_status`、`web_save_secret`、`web_test` |
| Agent/变更/附件/参考/续写 | `agent_*`、`changes_*`、`attachments_*`、`references_*`、`prediction_*` | `agent_start`、`agent_answer`、`changes_accept` |
| 导出 | `exports_*` | `exports_save_pdf`、`exports_pandoc_convert` |
| 编辑器桥 | `bridge_respond` | 渲染端回传响应 |

参数命名采用 Tauri 默认的 camelCase 对应 Rust snake_case（如 `{ documentId, baseRevision }` ↔ `document_id, base_revision`）。

### 4.2 事件方向

事件名统一定义在 `src-tauri/src/events.rs` 与 `src/renderer/lib/tauriApi.ts`：

| 事件 | 载荷 | 前端使用方 |
| --- | --- | --- |
| `moye://document-changed` | `{ snapshot, origin }` | `documents.applySnapshot` |
| `moye://document-conflict` | `{ conflict }` | `documents.setConflict` |
| `moye://document-opened` | `DocumentSnapshot` | 外部打开激活标签并只读；Agent 新建文档打开标签 |
| `moye://settings-changed` | `AppSettings` | `settings` store |
| `moye://workspace-changed` | `{ workspaceId, reason, relativePath }` | 工作区防抖刷新 |
| `moye://agent-event` | `TaskEvent` | `agent.handleEvent` |
| `moye://toast` | `{ message, tone }` | Toast 提示 |
| `moye://close-requested` | 无 | `ClosePrompt` |
| `moye://update-changed` | `UpdateState` | 更新进度展示 |
| `moye://editor-request` | `EditorRequest` | `EditorHost` 桥接回调 |

## 5. 关键流程

### 5.1 启动与恢复

1. `lib.rs::run()` 解析命令行中的首个 Markdown/文本文件并放入启动队列。
2. `setup` 定位应用数据目录与资源目录（`md-icons`），创建 `AppPaths` 并装配 `AppState`；`Runtime` 持有全部 `Arc` 服务句柄。
3. `bootstrap()` 恢复工作区根、上次会话与打开列表；首次启动创建示例工作区与默认文稿。
4. 启动 `watcher::start`（每 1.5 秒对齐工作区根目录并重建 `notify` 监听）；`appBehavior.autoUpdate` 为真时延迟 4 秒静默检查更新。
5. 前端初始化完成后调用 `app_renderer_ready`，Rust 投递排队的外部打开请求；第二实例经单实例插件合并到同一队列。

### 5.2 文稿保存与只读

- `documents_update` 校验 `baseRevision`，过期请求返回 `REVISION_CONFLICT`；每次真实更新写入恢复草稿。
- `documents_save` 先比对磁盘指纹识别冲突，再以临时文件 + `fsync` + `rename` 原子写入，并按原 EOL/BOM 还原。
- 外部打开与拖入的文稿仍由前端 `TabState.readOnly` 标记只读；Rust 侧保持相同快照与保存语义。

### 5.3 Agent 工具循环与流式输出

```text
agent_start(input)
  ├─ 解析 provider 能力 / 范围（auto→workspace 或 document）/ 同步当前文稿
  ├─ 过滤附件与参考材料，build_context 生成预算内片段，装配系统提示
  ├─ 任务登记并广播 started；后台 spawn 运行循环
  └─ for round < maxRounds:
       chat_stream(messages, tools)
         ├─ SSE text_delta → 记录并广播 text_delta
         ├─ delta.tool_calls 按 index 聚合 → [{callId,name,arguments}]
         └─ 无工具调用 → completed 并写历史
       for call in tool_calls:
         tool_started → execute_tool（读取/搜索/引用/联网/提案/澄清）
         ├─ request_clarification → 广播 clarification，oneshot 等待用户答复
         │   （agent_answer 投递；超时 10 分钟；取消解除等待）
         ├─ propose_changes → changes.create_proposal_from_model 冻结提案
         │   ├─ 审阅后按审批设置自动应用（full_access/assisted）→ applied
         │   └─ 否则广播 proposal_ready 等待用户审阅
         └─ 其他工具 → tool_finished，结果 JSON 进入 tool 消息继续下一轮
```

- **工具清单**（按模式与联网开关裁剪）：`get_active_document`、`open_workspace_file`、`list_workspace_files`、`search_documents`、`get_document_outline`、`read_section`、`read_document`、`request_clarification`、`propose_changes`（问答模式禁用）、`list_task_sources`、`read_source_chunk`、`web_search`、`fetch_url`、`browse_page`（需浏览器渲染开启）。
- **上下文融合**：当前文稿元数据与标题大纲、选区（≤1500 字符）、附件名称/视觉图片（≤4 张，文档本地图片转 data URL）、参考材料预算片段（14,000 字符，按查询相关度排序且每来源保留首段）、写作风格描述；系统提示包含硬性规则、定位语义、表格规则、引用规则与联网规则。
- **引注**：`propose_changes` 对 `insert_markdown`/`replace_range` 调用 `apply_citations`，把 `[S1]` 转为 `[^s1]` 并追加脚注定义；未提供的来源编号返回 `CITATION_INVALID`。
- **失败与重试**：可重试错误（超时、限流）在单轮自动重试一次；连续 3 次工具失败或超出轮次上限终止任务并广播 `failed`；取消标记会中断 SSE 读取（≤250ms 轮询）并解除澄清等待。

### 5.4 变更审阅与事务

1. **冻结**：`create_proposal_from_model` 校验结构与表格尺寸，补全 `operationId`，解析目标元数据，计算 `risk`（结构变更或多文档为 high）与 `proposalDigest`，持久化到 `changes/{id}.json`。
2. **审阅**：`review` 按文档分组，以 UTF-16 偏移重新规划每个操作（插入按章节锚点定位并补齐空行、替换断言旧文本），生成统一行级差异（截断至 600 行并保留 ±3 行上下文）、表格/ Markdown 预览；校验参考材料指纹；`autoApplicable` 要求低风险、单文件、无问题且不触发大体量改写阈值。
3. **应用**：`accept` 复核状态、摘要与参考指纹后创建事务账本（`{txn}.txn.json`），先与活动编辑器同步缓冲区，再按「文本修改 → 新建 → 删除」执行：
   - 活动文稿经编辑器桥 `apply` 事务应用（带 `expectedRevision`），成功后将返回文本写回会话并广播 `document-changed`；
   - 后台文稿（未在标签页显示的会话）直接原子写盘；
   - 所有操作在修改前保留恢复副本（草稿文本或磁盘文件副本）；
   - 部分失败保留账本并返回 `partially_applied` / `conflict` / `failed`。
4. **恢复**：`restore` 逆序处理已应用步骤：新建则校验 `afterHash` 后删除；删除则从备份复制回原位置；文本修改要求当前正文仍等于 `afterHash`，经桥或后台写盘恢复备份内容；任何不一致标记冲突而不覆盖用户新修改。

### 5.5 光标续写

`prediction_request` 校验禁用开关与自动触发开关 → 校验 `revision` 与 `offset` → 每分钟限频 → 取消在途请求 → 以 `(documentId, revision, offset, sourceSetDigest, styleDigest, provider updatedAt)` 组成上下文键并叠加前后文计算缓存键（3 分钟有效、上限 60 条）→ 组装续写系统提示（含风格与参考片段）→ 流式调用模型 → 清理代码围栏、解释前缀、引号与后文重复并截断 600 字符。`prediction_cancel` 置位取消标记。

### 5.6 参考材料与联网

- **格式**：Markdown/文本按标题章节切片（保留 `headingPath` 与 UTF-16 范围），无标题按段落切片；HTML 走轻量正文提取；PDF 保存原文件用于内嵌预览并用 `pdf-extract` 提取正文（扫描件/加密返回 `SOURCE_UNREADABLE`）；DOCX 读取 `word/document.xml` 段落；PPTX 逐页提取；XLSX 解析共享字符串与工作表单元格；ODT/ODS/ODP 提取 `content.xml`。
- **联网**：`web::search` 支持 Tavily、博查、SearXNG、元宝（含各自时效参数与错误映射），结果去重并过滤非公网链接；`fetch_page` 逐跳解析域名并固定连接地址，拒绝私网/回环/链路本地/保留段，限制 2MB 与仅 text/html 等类型；`browse_page` 用无头 Edge/Chrome `--dump-dom` 渲染后提取正文。
- **联网预算**：每任务按设置 `web.maxCallsPerTask` 扣减；`fetch_url` / `browse_page` 取回的页面登记为参考材料并重新计算引用标签。

### 5.7 工作区监听

`watcher.rs` 后台任务维护 `notify` 递归监听器；文件变化经 280ms 节流后广播 `workspace-changed`，并在延迟 120ms 后检查全部已打开文稿：无本地修改且磁盘变化时自动重载并广播 `document-changed`（origin=`external`）；存在未保存修改时广播 `document-conflict`。

### 5.8 主题导入、图标与更新

- **主题**：`themes_import` 选择 CSS → 校验大小 → 本地 `url()` 资源转 data URL（远程资源替换为 `none` 并计数）→ 选择器加 `[data-doc-theme="doc-theme_…"]` 作用域（递归处理 `@media/@supports`，保留 `@font-face/@keyframes`）→ 生成覆盖度报告与 `meta.json` / `theme.css` / `live.css`。
- **图标**：`app_apply_file_icon` 从资源目录/安装目录/开发目录查找 `.ico`，通过 PowerShell 写入 `HKCU\Software\Classes\<ProgID>\DefaultIcon` 并调用 `SHChangeNotify` 刷新图标缓存。
- **更新**：`updater.rs` 按 `vX.Y.Z` 语义比较版本，下载匹配平台资产（`.exe/.msi` 等）到 `cache/updates` 并广播进度，安装时启动安装器并退出；错误状态区分网络失败与 GitHub 匿名限流。

## 6. 功能对照

| 能力 | 状态 | 备注 |
| --- | --- | --- |
| 设置、路径、密钥、文稿、工作区、工作区监听 | 已完成 | 含 EOL/BOM/冲突/恢复草稿与外部变更检测 |
| 图片插入与资源目录、内联图片、Markdown 导出（HTML/ZIP/单文件/PDF/Pandoc） | 已完成 | PDF 与浏览器渲染依赖本机 Edge/Chrome；Pandoc 需本机安装 |
| 问答型 Agent + 历史 | 已完成 | SSE 逐 token 流式、思考/生成阶段、取消与重试 |
| 工具调用、提案审阅、多文件事务、恢复 | 已完成 | 全部工具与 `changes_*` 接通；审阅弹窗与自动应用链路可用 |
| 澄清问答 | 已完成 | 任务挂起等待 `agent_answer`，超时/取消解除等待 |
| 光标续写 | 已完成 | 限频、缓存、单在途取消与输出清理 |
| 联网搜索/抓取、浏览器渲染 | 已完成 | Tavily/博查/SearXNG/元宝；公网校验与预算 |
| 参考材料多格式解析 | 已完成 | Markdown/文本/CSV/JSON/HTML/PDF/DOCX/PPTX/XLSX/ODT 系列 |
| 写作风格、附件、内置/导入主题 | 已完成 | 风格进入提示；主题导入含隔离与报告 |
| 剪贴板图片、`.md` 图标切换、自动更新 | 已完成 | 图标为 HKCU 用户级；更新读取 GitHub Releases 资产 |
| 托盘、单实例、拖放桥、无边框拖拽、关闭拦截 | 已完成 | 与 Electron 版体验一致 |

已知差异：

1. 资源管理器图标切换仅写 HKCU 级 ProgID，如存在 `UserChoice` 用户选择需重新确认默认应用后生效。
2. 无头浏览器渲染与 PDF 导出依赖本机 Edge/Chrome；缺失时 `browse_page` 返回明确错误。
3. 扫描版/加密 PDF 只能预览原文件，正文提取返回 `SOURCE_UNREADABLE`。
4. 自动更新需发布流程在 GitHub Releases 上传 Tauri 安装包（`.exe`/`.msi`）；签名可按发布需要再配置。

## 7. 验证

- `npm run typecheck`：通过（Node + Web）。
- `npm test`：19 个测试文件、128 项测试通过。
- `npm run build:web`：Vite 渲染端构建成功，产物位于 `out/renderer`。
- `cargo check --target x86_64-pc-windows-msvc`：通过，零警告；`cargo fmt --check` 通过。
- `cargo test --lib`：24 项 Rust 纯逻辑测试通过（偏移/大纲/表格/规划/差异/引注/续写/联网校验/提案冻结与审阅等）。
- `cargo build --target x86_64-pc-windows-msvc`：debug 与 release 可执行文件成功链接。
- `npm run tauri:build`：Release NSIS 安装包构建成功——本地产物 `src-tauri/target/release/bundle/nsis/小彭友_2.0.0_x64-setup.exe`（6.32 MB；发布资产名为 `MarkdownAiIDE-2.0.0-x64-Setup.exe`），release 可执行文件 `moye-markdown-ide.exe` 约 12 MB。默认打包目标已收敛为 `nsis`，避免额外依赖 WiX 下载。

> 说明：本机工具链为 Rust `stable-x86_64-pc-windows-msvc` + Visual Studio Build Tools 2026（MSVC 14.51）+ Windows 11 SDK 10.0.26100 + WebView2 Runtime。

## 8. 后续建议

1. 在真实发布流水线补齐 Tauri 安装包上传与代码签名，随后验证自动更新的端到端下载与静默安装。
2. 增加窗口级端到端回归（拖入只读、AI 审阅应用与恢复、托盘关闭、外部修改冲突）。
3. 如需更强的复杂 PDF 解析，可在保持现有错误语义的前提下替换为 pdfium 等方案。
4. 关注 Tauri 2 新版本对资源与 NSIS 打包的变更，保持 `capabilities` 与 CSP 最小权限。

## 9. 变更文件索引

- 新增：`src-tauri/src/{markdown,changes,runtime,prediction,web,updater,watcher,fileicon}.rs`、`src-tauri/icons/md-icons/*`、`src/renderer/lib/tauriApi.ts`、`vite.tauri.config.ts`、本文件、`src-tauri/README.md`。
- 重写/扩充：`src-tauri/src/{agent,references,themes,state,providers,commands/ai,commands/app,commands/settings,lib}.rs`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`。
- 前端修改：`src/renderer/main.ts`、`src/renderer/shell/CenterPanel.vue`、`src/renderer/panels/LeftPanel.vue`、`src/renderer/shell/TopBar.vue`、`src/renderer/styles/layout.css`。
- 主线保留：`src/main/`、`src/preload/`、`electron-builder.yml` 等 Electron 入口不做破坏性修改。
