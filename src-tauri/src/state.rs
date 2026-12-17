//! 应用运行状态：服务装配与跨命令共享的同步原语。
//!
//! 所有可变服务使用 `Arc<std::sync::Mutex<_>>` 共享，异步任务与命令通过克隆句柄访问；
//! 同步临界区只做内存读写，文件与网络操作在释放锁后执行。

use crate::agent::AgentService;
use crate::attachments::AttachmentService;
use crate::bridge::EditorBridge;
use crate::changes::ChangeService;
use crate::documents::DocumentService;
use crate::paths::AppPaths;
use crate::prediction::PredictionService;
use crate::providers::ProviderService;
use crate::references::ReferenceService;
use crate::runtime::Runtime;
use crate::secrets::SecretService;
use crate::settings::SettingsStore;
use crate::styles::StyleService;
use crate::themes::ThemeService;
use crate::updater::Updater;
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
    pub settings: Arc<Mutex<SettingsStore>>,
    pub workspace: Arc<Mutex<WorkspaceService>>,
    pub documents: Arc<Mutex<DocumentService>>,
    pub secrets: Arc<SecretService>,
    pub providers: Arc<Mutex<ProviderService>>,
    pub styles: Arc<Mutex<StyleService>>,
    pub attachments: Arc<Mutex<AttachmentService>>,
    pub themes: Arc<ThemeService>,
    pub references: Arc<Mutex<ReferenceService>>,
    pub changes: Arc<Mutex<ChangeService>>,
    pub predictions: Arc<Mutex<PredictionService>>,
    pub bridge: Arc<EditorBridge>,
    pub agent: Arc<AgentService>,
    pub updater: Arc<Updater>,
    pub launch: Mutex<LaunchState>,
}

impl AppState {
    /// 装配应用状态；调用前确保数据目录已创建。
    pub fn new(app: AppHandle, paths: AppPaths) -> Self {
        let secrets = Arc::new(SecretService::new(paths.clone()));
        secrets.load();
        let mut settings_store = SettingsStore::new(paths.clone());
        settings_store.load();
        let settings = Arc::new(Mutex::new(settings_store));
        let mut providers_store = ProviderService::new(paths.clone());
        providers_store.load(&secrets);
        let providers = Arc::new(Mutex::new(providers_store));
        let mut styles_store = StyleService::new(paths.clone());
        styles_store.load();
        let styles = Arc::new(Mutex::new(styles_store));
        let mut attachments_store = AttachmentService::new(paths.clone());
        attachments_store.load();
        let attachments = Arc::new(Mutex::new(attachments_store));
        let workspace = Arc::new(Mutex::new(WorkspaceService::new(paths.clone())));
        let documents = Arc::new(Mutex::new(DocumentService::new()));
        let references = Arc::new(Mutex::new(ReferenceService::new(paths.clone())));
        let changes = Arc::new(Mutex::new(ChangeService::new(paths.clone())));
        let predictions = Arc::new(Mutex::new(PredictionService::new()));
        let bridge = Arc::new(EditorBridge::new());
        let themes = Arc::new(ThemeService::new(paths.clone()));
        let runtime = Runtime {
            paths: paths.clone(),
            settings: Arc::clone(&settings),
            workspace: Arc::clone(&workspace),
            documents: Arc::clone(&documents),
            secrets: Arc::clone(&secrets),
            providers: Arc::clone(&providers),
            styles: Arc::clone(&styles),
            attachments: Arc::clone(&attachments),
            references: Arc::clone(&references),
            changes: Arc::clone(&changes),
            bridge: Arc::clone(&bridge),
        };
        let agent = Arc::new(AgentService::new(runtime, paths.clone()));
        let updater = Arc::new(Updater::new(paths.clone()));
        Self {
            app,
            paths,
            settings,
            workspace,
            documents,
            secrets,
            providers,
            styles,
            attachments,
            themes,
            references,
            changes,
            predictions,
            bridge,
            agent,
            updater,
            launch: Mutex::new(LaunchState::default()),
        }
    }

    /// 构造可在异步任务中持有的运行时句柄集合。
    pub fn runtime(&self) -> Runtime {
        Runtime {
            paths: self.paths.clone(),
            settings: Arc::clone(&self.settings),
            workspace: Arc::clone(&self.workspace),
            documents: Arc::clone(&self.documents),
            secrets: Arc::clone(&self.secrets),
            providers: Arc::clone(&self.providers),
            styles: Arc::clone(&self.styles),
            attachments: Arc::clone(&self.attachments),
            references: Arc::clone(&self.references),
            changes: Arc::clone(&self.changes),
            bridge: Arc::clone(&self.bridge),
        }
    }
}
