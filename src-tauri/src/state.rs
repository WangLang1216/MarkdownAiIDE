//! 应用运行状态：服务装配与跨命令共享的同步原语。
//!
//! 所有可变服务使用 `std::sync::Mutex` 保护，命令内只做短临界区操作；
//! 文件对话框、HTTP 请求等异步操作在持锁之前完成，避免阻塞事件循环。

use crate::agent::AgentService;
use crate::attachments::AttachmentService;
use crate::bridge::EditorBridge;
use crate::documents::DocumentService;
use crate::paths::AppPaths;
use crate::providers::ProviderService;
use crate::references::ReferenceService;
use crate::secrets::SecretService;
use crate::settings::SettingsStore;
use crate::styles::StyleService;
use crate::themes::ThemeService;
use crate::workspace::WorkspaceService;
use std::sync::{Arc, Mutex};
use tauri::AppHandle;

/// 冷启动/第二实例暂存的外部打开请求。
#[derive(Default)]
pub struct LaunchState {
    pub paths: Vec<String>,
    pub ready: bool,
}

/// 全部主进程服务。
pub struct AppState {
    pub app: AppHandle,
    pub paths: AppPaths,
    pub settings: Mutex<SettingsStore>,
    pub workspace: Mutex<WorkspaceService>,
    pub documents: Mutex<DocumentService>,
    pub secrets: Arc<SecretService>,
    pub providers: Mutex<ProviderService>,
    pub styles: Mutex<StyleService>,
    pub attachments: Mutex<AttachmentService>,
    pub themes: ThemeService,
    pub references: Mutex<ReferenceService>,
    pub agent: AgentService,
    pub bridge: EditorBridge,
    pub launch: Mutex<LaunchState>,
}

impl AppState {
    /// 装配应用状态；调用前确保数据目录已创建。
    pub fn new(app: AppHandle, paths: AppPaths) -> Self {
        let secrets = Arc::new(SecretService::new(paths.clone()));
        secrets.load();
        let mut settings = SettingsStore::new(paths.clone());
        settings.load();
        let mut providers = ProviderService::new(paths.clone());
        providers.load(&secrets);
        let mut styles = StyleService::new(paths.clone());
        styles.load();
        let mut attachments = AttachmentService::new(paths.clone());
        attachments.load();
        let workspace = WorkspaceService::new(paths.clone());
        Self {
            app,
            themes: ThemeService::new(paths.clone()),
            references: Mutex::new(ReferenceService::new(paths.clone())),
            agent: AgentService::new(paths.clone()),
            settings: Mutex::new(settings),
            workspace: Mutex::new(workspace),
            documents: Mutex::new(DocumentService::new()),
            secrets,
            providers: Mutex::new(providers),
            styles: Mutex::new(styles),
            attachments: Mutex::new(attachments),
            bridge: EditorBridge::new(),
            launch: Mutex::new(LaunchState::default()),
            paths,
        }
    }
}
