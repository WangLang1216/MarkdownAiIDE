# 小彭友 · Tauri 2 / Rust 主进程

本目录是 `feat/rust-tauri` 分支的桌面主进程实现（路线 A）：**用 Tauri 2 + Rust 重写 Electron 主进程，保留 `src/renderer` 的 Vue 3 + CodeMirror 6 前端**。

> Electron 版本仍保留在 `main` 分支并作为稳定基线；本分支按模块渐进对齐功能，未完成项在下方「功能对照」与 `docs/05-Rust-Tauri重写实现说明.md` 中明确列出。

## 目录结构

```text
src-tauri/
├── Cargo.toml                 Rust 包与依赖（Tauri 2、tokio、reqwest、serde、zip、keyring 等）
├── build.rs                   tauri-build 入口
├── tauri.conf.json            应用标识、窗口、CSP、打包与 .md 文件关联
├── capabilities/default.json  主窗口最小权限（core:default）
├── icons/                     由 resources/icon.png 生成的桌面图标集
└── src/
    ├── main.rs                可执行入口
    ├── lib.rs                 应用启动、单实例、冷启动文件、工作区/会话恢复
    ├── state.rs               全局 AppState：设置、工作区、文稿、AI、桥接等服务
    ├── error.rs               统一 AppError（code/message/retryable/details）
    ├── events.rs              主进程广播事件名与发送辅助
    ├── paths.rs               应用数据目录（与 Electron 版字段对齐）
    ├── utils.rs               SHA-256、原子写入、EOL/BOM、路径边界校验
    ├── settings.rs            设置默认值、合并、迁移与持久化
    ├── secrets.rs             系统凭据库（keyring）与加密回退存储
    ├── documents.rs           文稿会话、保存冲突、恢复草稿、图片资产
    ├── workspace.rs           多工作目录、文件树、搜索、文件操作
    ├── providers.rs           OpenAI 兼容 Provider 配置、连接测试、Chat 调用
    ├── agent.rs               Agent 任务生命周期、问答与历史
    ├── bridge.rs              编辑器桥（sync/apply/reveal 请求-响应）
    ├── styles.rs              写作风格预设
    ├── attachments.rs         任务图片附件缓存
    ├── references.rs          参考材料索引与片段预览
    ├── themes.rs              内置/导入主题列表与 CSS 读取
    ├── exports.rs             HTML/Markdown/ZIP/单文件内联、PDF 与 Pandoc
    └── commands/              Tauri commands（按领域拆分）
        ├── app.rs             窗口、剪贴板、更新占位、桥接响应
        ├── documents.rs       文稿命令
        ├── workspace.rs       工作区命令
        ├── settings.rs        设置 / Provider / 联网 / 风格 / 主题
        ├── ai.rs              Agent / 变更 / 附件 / 参考 / 续写
        └── exports.rs         导出命令
```

## 前端适配

- 新增 `src/renderer/lib/tauriApi.ts`：用 `@tauri-apps/api` 的 `invoke` / `listen` 实现与 `DesktopAPI` 完全同形的 `window.api`。
- `src/renderer/main.ts` 在检测到 Tauri 运行时（`__TAURI_INTERNALS__`）时安装适配层；Electron 构建继续由 `src/preload/index.ts` 注入，互不影响。
- Tauri 默认接管系统文件拖放，`installTauriDragBridge()` 把 `onDragDropEvent` 转成 `moye:tauri-drop` DOM 事件，`CenterPanel.vue` 据此在标签栏落点打开文稿并保持只读状态。
- 新增 `vite.tauri.config.ts` 与 `npm run dev:web` / `build:web`，构建产物输出到 `out/renderer`。

## 命令与事件

- 命令名在 `src-tauri/src/commands/` 中按领域前缀注册（如 `documents_save`、`workspace_tree`），参数与返回值保持 `src/shared/types.ts` 的 camelCase 形状。
- 事件名统一使用 `moye://...`：`moye://agent-event`、`moye://workspace-changed`、`moye://document-changed`、`moye://document-conflict`、`moye://document-opened`、`moye://settings-changed`、`moye://toast`、`moye://close-requested`、`moye://editor-request`。
- 编辑器桥协议不变：Rust 广播带 `requestId` 的请求，前端完成 CodeMirror 事务后通过 `bridge_respond` 回传。

## 功能对照（相对 Electron 主进程）

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 窗口控制 / 自定义标题栏 / 关闭询问 / 系统托盘 | 已实现 | 关闭到托盘后从托盘恢复；Alt+F4 等系统关闭同样按设置处理 |
| 单实例、命令行/文件关联冷启动、`open-file` | 已实现 | `tauri-plugin-single-instance` + 启动队列 |
| 设置读写、默认值、重置 | 已实现 | JSON 合并与字段范围收敛 |
| 文稿打开/编辑同步/保存/另存/冲突/恢复草稿 | 已实现 | CRLF/BOM 往返与原子写入 |
| 外部打开/拖入标签只读 | 已实现 | `documentOpened` 与拖放桥均置只读 |
| 多工作目录、文件树、搜索、重命名/移动/删除 | 已实现 | 删除回落到应用恢复区，目录仅删除空目录 |
| 图片插入、图片预览、Markdown 资源包/单文件导出 | 已实现 | 内联图片与 zip 打包 |
| PDF 导出 | 已实现（依赖本机 Edge/Chromium） | 无头浏览器打印 |
| Pandoc 导入/导出 | 已实现 | 需要本机安装 pandoc |
| Provider 配置、连接测试、问答型 Agent、历史 | 已实现 | 支持 mock 与 OpenAI 兼容接口；当前为整段回复，非逐 token 流式 |
| 附件缓存、文本/Markdown 参考材料、风格预设、内置主题 | 已实现 | 结构与 Electron 对齐 |
| 工具调用、提案审阅、多文件事务、事务恢复 | 未完成 | `changes_*` 返回明确 `CAPABILITY_MISSING` |
| 光标续写 | 未完成 | `prediction_request` 返回 `null` |
| 联网搜索/抓取、PDF/DOCX/PPTX/XLSX 参考解析 | 未完成 | 明确返回错误，不静默降级 |
| 图片剪贴板、资源管理器图标改写、自动更新 | 未完成 | 托盘已完成；其余待后续里程碑接入 |
| 工作区文件监听实时刷新 | 未完成 | 当前由显式操作与手动刷新触发 |

## 开发与验证

前置：Node.js 22+、Rust stable、Tauri 2 系统依赖（Windows 推荐 MSVC Build Tools 与 WebView2 Runtime）。

```bash
cd <repo>
npm ci
npm run dev:web          # 仅启动 Vite 渲染端（http://127.0.0.1:1420）
npm run tauri:dev        # Tauri 开发模式
npm run tauri:build      # 生成安装包（需先配置签名/图标）
npm run typecheck        # TypeScript 类型检查
npm test                 # 前端与共享逻辑单测
cd src-tauri && cargo test   # Rust 纯逻辑单测（14 项）
cd src-tauri && cargo check  # Rust 类型与命令检查
```

已验证：
- `npm run typecheck` 通过；
- `npm test`（19 文件 / 128 项）通过；
- `npm run build:web` 通过；
- `cargo check` 零警告、`cargo test --lib` 14 项通过。

## 安全边界

- 渲染端仍是无 Node 能力的 WebView，所有文件/网络/密钥操作经显式 Tauri commands 进入 Rust。
- 路径操作基于规范化真实路径校验，工作区相对路径拒绝绝对路径与 `..` 穿越；工作区外打开需显式授权（文件对话框/拖放）。
- 内容安全策略（CSP）限制脚本仅来自 `self`，禁止 frame/object/form，仅允许受控图片与 IPC 连接。
- API Key 不进入设置、日志与前端状态；优先存入系统凭据库，回退文件只保存编码后的密文形式。

## 后续里程碑

1. 工具调用与 Agent 逐 token 流式事件，`changes_*` 多文件事务、提案审阅与恢复；
2. 文件监听（`notify`）与工作区自动刷新、外部变更检测；
3. 自动更新、文件关联图标与图片剪贴板；
4. 联网搜索/正文抓取、PDF/DOCX 等参考解析、续写调度；
5. Markdown 区间算法对照测试与安装包端到端回归。
