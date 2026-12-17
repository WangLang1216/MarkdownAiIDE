# 小彭友 · Tauri 2 / Rust 主进程

本目录是 `feat/rust-tauri` 分支的桌面主进程实现（路线 A）：**用 Tauri 2 + Rust 重写 Electron 主进程，保留 `src/renderer` 的 Vue 3 + CodeMirror 6 前端**。

> Electron 版本仍保留在 `main` 分支作为稳定基线；本分支已补齐路线 A 的全部功能项，下文「功能对照」列出与 Electron 主进程的对齐情况与少量平台差异。

## 目录结构

```text
src-tauri/
├── Cargo.toml                 Rust 包与依赖（Tauri 2、tokio、reqwest、serde、zip、keyring、
│                              pdf-extract、similar、notify、futures-util 等）
├── build.rs                   tauri-build 入口
├── tauri.conf.json            应用标识、窗口、CSP、打包、.md 文件关联与 md-icons 资源
├── capabilities/default.json  主窗口最小权限（core:default）
├── icons/                     由 resources/icon.png 生成的桌面图标集；icons/md-icons 随包资源
└── src/
    ├── main.rs                可执行入口
    ├── lib.rs                 应用启动、单实例、托盘、冷启动文件、工作区/会话恢复
    ├── state.rs               全局 AppState 与 Runtime 装配（共享 Arc 服务句柄）
    ├── runtime.rs             后台任务运行时：聚合服务句柄、文稿缓冲同步与事件广播
    ├── error.rs               统一 AppError（code/message/retryable/details）
    ├── events.rs              主进程广播事件名与发送辅助
    ├── paths.rs               应用数据目录（与 Electron 版字段对齐）
    ├── utils.rs               SHA-256、原子写入、EOL/BOM、路径边界校验
    ├── settings.rs            设置默认值、合并、迁移与持久化
    ├── secrets.rs             系统凭据库（keyring）与加密回退存储
    ├── documents.rs           文稿会话、保存冲突、恢复草稿、图片资产
    ├── workspace.rs           多工作目录、文件树、搜索、文件操作
    ├── markdown.rs            UTF-16 偏移、标题大纲、GFM 表格、区间编辑规划与行级差异
    ├── changes.rs             变更提案冻结、审阅、应用事务、备份与比较恢复
    ├── bridge.rs              编辑器桥（sync/apply/reveal 请求-响应）
    ├── providers.rs           OpenAI 兼容 Provider 配置、连接测试、SSE 流式对话与工具调用
    ├── agent.rs               Agent 任务循环：工具调用、澄清问答、上下文融合、自动应用、历史
    ├── prediction.rs          光标续写：限频、上下文指纹缓存、取消与输出清理
    ├── web.rs                 联网服务：Tavily/博查/SearXNG/元宝检索、正文抓取与无头浏览器渲染
    ├── references.rs          参考材料：多格式解析、片段定位、上下文预算与 [S1] 脚注编译
    ├── attachments.rs         任务图片附件缓存
    ├── styles.rs              写作风格预设（含摘要与提示描述）
    ├── themes.rs              内置/导入主题：CSS 隔离、资源内联与兼容性报告
    ├── fileicon.rs            资源管理器 .md 图标切换（当前用户级 ProgID）
    ├── watcher.rs             工作区文件监听（notify）与文稿外部变更检查
    ├── updater.rs             GitHub Releases 自动更新：检查、下载进度与启动安装
    ├── exports.rs             HTML/Markdown/ZIP/单文件内联、PDF 与 Pandoc
    └── commands/              Tauri commands（按领域拆分）
        ├── app.rs             窗口、剪贴板（含图片）、文件图标、更新、桥接响应
        ├── documents.rs       文稿命令
        ├── workspace.rs       工作区命令
        ├── settings.rs        设置 / Provider / 联网 / 风格 / 主题导入
        ├── ai.rs              Agent / 变更 / 附件 / 参考 / 续写
        └── exports.rs         导出命令
```

## 前端适配

- `src/renderer/lib/tauriApi.ts`：用 `@tauri-apps/api` 的 `invoke` / `listen` 实现与 `DesktopAPI` 完全同形的 `window.api`。
- `src/renderer/main.ts` 在检测到 Tauri 运行时（`__TAURI_INTERNALS__`）时安装适配层；Electron 构建继续由 `src/preload/index.ts` 注入，互不影响。
- Tauri 默认接管系统文件拖放，`installTauriDragBridge()` 把 `onDragDropEvent` 转成 `moye:tauri-drop` DOM 事件，`CenterPanel.vue` 据此在标签栏落点打开文稿并保持只读状态；`LeftPanel.vue` 用同一事件把文件夹追加为工作目录。
- 新增 `vite.tauri.config.ts` 与 `npm run dev:web` / `build:web`，构建产物输出到 `out/renderer`。

## 命令与事件

- 命令名在 `src-tauri/src/commands/` 中按领域前缀注册（如 `documents_save`、`workspace_tree`），参数与返回值保持 `src/shared/types.ts` 的 camelCase 形状；前端 `tauriApi.ts` 的 109 个调用命令与 Rust 注册表完全一致。
- 事件名统一使用 `moye://...`：`moye://agent-event`、`moye://workspace-changed`、`moye://document-changed`、`moye://document-conflict`、`moye://document-opened`、`moye://settings-changed`、`moye://toast`、`moye://close-requested`、`moye://update-changed`、`moye://editor-request`。
- 编辑器桥协议不变：Rust 广播带 `requestId` 的请求（`sync` / `apply` / `reveal`），前端完成 CodeMirror 事务后通过 `bridge_respond` 回传。

## 功能对照（相对 Electron 主进程）

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 窗口控制 / 自定义标题栏 / 关闭询问 / 系统托盘 | 已实现 | 关闭到托盘后从托盘恢复；Alt+F4 等系统关闭同样按设置处理 |
| 单实例、命令行/文件关联冷启动、`open-file` | 已实现 | `tauri-plugin-single-instance` + 启动队列 |
| 设置读写、默认值、重置 | 已实现 | JSON 合并与字段范围收敛 |
| 文稿打开/编辑同步/保存/另存/冲突/恢复草稿 | 已实现 | CRLF/BOM 往返与原子写入 |
| 外部打开/拖入标签只读 | 已实现 | `documentOpened` 与拖放桥均置只读 |
| 多工作目录、文件树、搜索、重命名/移动/删除 | 已实现 | 删除回落到应用恢复区，目录仅删除空目录 |
| 工作区实时监听与外部变更检测 | 已实现 | `notify` 递归监听 + 节流广播；无本地修改自动重载，有修改报冲突 |
| 图片插入、图片预览、Markdown 资源包/单文件导出 | 已实现 | 内联图片与 zip 打包 |
| PDF 导出 | 已实现（依赖本机 Edge/Chromium） | 无头浏览器打印 |
| Pandoc 导入/导出 | 已实现 | 需要本机安装 pandoc |
| Provider 配置、连接测试 | 已实现 | mock 与 OpenAI 兼容；支持 `/v1` 根地址与完整端点 |
| Agent 工具调用、逐 token 流式、澄清问答、自动应用 | 已实现 | OpenAI 兼容流式工具调用；上下文融合参考片段、风格、附件与视觉图片 |
| 变更提案审阅、多文件事务、备份与比较恢复 | 已实现 | `changes_*` 全部接通；文本编辑经编辑器桥事务或后台原子写盘 |
| 光标续写 | 已实现 | 限频、单在途取消、上下文指纹缓存与输出清理；mock 模型不产生候选 |
| 附件缓存、参考材料多格式解析 | 已实现 | Markdown/文本/CSV/JSON/HTML、PDF、DOCX、PPTX、XLSX、ODT/ODS/ODP、网页 |
| 联网搜索/抓取与浏览器渲染 | 已实现 | Tavily / 博查 / SearXNG / 元宝；正文抓取带公网地址与体积限制；无头 Edge/Chrome 渲染兜底 |
| 写作风格预设 | 已实现 | 选择后进入 Agent 与续写系统提示 |
| 主题导入与隔离 | 已实现 | 选择 Typora CSS，内联本地资源（远程阻断）、选择器隔离与兼容性报告 |
| 图片剪贴板 | 已实现 | data URL 或本地文件解码后写入系统剪贴板 |
| 资源管理器 .md 图标切换 | 已实现（当前用户级） | 写入 HKCU 下 ProgID 的 DefaultIcon 并通知外壳刷新；不修改系统级关联 |
| 自动更新 | 已实现 | GitHub Releases 检查、资产下载进度、启动安装；发布资产需包含 Tauri 安装包 |

## 开发与验证

前置：Node.js 22+、Rust stable（MSVC 工具链）、Visual Studio Build Tools（含 MSVC 与 Windows 10/11 SDK）、WebView2 Runtime。可选：pandoc、Edge/Chrome（PDF 导出、浏览器渲染与联网兜底）。

```bash
cd <repo>
npm ci
npm run dev:web          # 仅启动 Vite 渲染端（http://127.0.0.1:1420）
npm run tauri:dev        # Tauri 开发模式
npm run tauri:build      # 生成 NSIS 安装包（输出在 src-tauri/target/release/bundle）
npm run typecheck        # TypeScript 类型检查
npm test                 # 前端与共享逻辑单测（19 文件 / 128 项）
cd src-tauri && cargo check   # Rust 类型与命令检查
cd src-tauri && cargo test --lib  # Rust 纯逻辑单测（24 项）
```

已验证：

- `npm run typecheck` 通过；
- `npm test`（19 个测试文件 / 128 项）通过；
- `npm run build:web` 通过；
- `cargo check --target x86_64-pc-windows-msvc` 零警告；
- `cargo test --lib` 24 项通过（含 UTF-16 偏移、大纲锚点、表格渲染、插入规划、差异、参考引注、续写清理、联网地址拦截、提案冻结与审阅等）；
- `cargo build --target x86_64-pc-windows-msvc`（debug/release）成功链接；
- `npm run tauri:build` 成功生成 NSIS 安装包：`src-tauri/target/release/bundle/nsis/小彭友_2.0.0_x64-setup.exe`（约 6.32 MB；发布资产名 `MarkdownAiIDE-2.0.0-x64-Setup.exe`）与 release 可执行文件 `moye-markdown-ide.exe`（约 12 MB）。打包目标已收敛为 `nsis`（避免额外下载 WiX）。

## 安全边界

- 渲染端仍是无 Node 能力的 WebView，所有文件/网络/密钥操作经显式 Tauri commands 进入 Rust。
- 路径操作基于规范化真实路径校验，工作区相对路径拒绝绝对路径与 `..` 穿越；工作区外打开需显式授权（文件对话框/拖放）。
- 联网抓取逐跳校验目标地址，拒绝本机、内网与云元数据网段，不携带 Cookie；浏览器渲染仅对公网地址启用。
- 模型提交的提案先做结构校验与区间断言，替换前比对旧文本，应用前复核摘要、版本与参考材料指纹；删除操作保留恢复副本。
- 内容安全策略（CSP）限制脚本仅来自 `self`，禁止 frame/object/form，仅允许受控图片与 IPC 连接。
- API Key 不进入设置、日志与前端状态；优先存入系统凭据库，回退文件只保存编码后的密文形式。

## 已知差异与后续

1. 资源管理器图标切换仅写入 HKCU 用户级 ProgID；若系统存在 `FileExts\UserChoice` 的用户选择，可能需要重新确认默认应用后生效。
2. 浏览器渲染依赖本机 Edge/Chrome 的无头模式；无浏览器时 `browse_page` 会明确报错。
3. 自动更新读取 GitHub Releases 的最新稳定 tag，下载 `.exe/.msi` 资产；需在发布流程中上传 Tauri 安装包并（可选）配置签名。
4. `pdf-extract` 对加密或扫描版 PDF 无法提取正文，会返回明确的 `SOURCE_UNREADABLE`，但原 PDF 仍可用于内嵌预览。
5. 窗口级端到端交互回归（拖入、托盘、AI 对话、审阅弹窗、更新安装）仍建议在发布前人工走查一次。
