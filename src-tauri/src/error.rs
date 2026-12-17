//! 统一错误模型：所有可预期失败都以 [`AppError`] 返回。
//!
//! 序列化结构与前端 `src/shared/errors.ts` 的 `AppErrorInfo` 保持一致，
//! 由 `src/renderer/lib/tauriApi.ts` 还原为带 `code` 字段的 Error。

use serde::Serialize;
use std::fmt;

/// 前端可分支处理的稳定错误码。
#[allow(dead_code)]
pub const ERROR_CODES: &[&str] = &[
    "TARGET_AMBIGUOUS",
    "REVISION_CONFLICT",
    "DISK_CONFLICT",
    "FILE_EXISTS",
    "FILE_NOT_FOUND",
    "OUT_OF_SCOPE",
    "CAPABILITY_MISSING",
    "IMAGE_UNCERTAIN",
    "INVALID_PROPOSAL",
    "INVALID_INPUT",
    "PROVIDER_AUTH",
    "PROVIDER_RATE_LIMIT",
    "PROVIDER_TIMEOUT",
    "PROVIDER_ERROR",
    "PROVIDER_NOT_CONFIGURED",
    "PARTIAL_APPLY",
    "RECOVERY_CONFLICT",
    "SAVE_FAILED",
    "SOURCE_UNREADABLE",
    "SOURCE_STALE",
    "SOURCE_CONFLICT",
    "SOURCE_OUT_OF_SCOPE",
    "SOURCE_BUDGET_EXCEEDED",
    "CITATION_INVALID",
    "PREDICTION_STALE",
    "PREDICTION_DISABLED",
    "THEME_INVALID",
    "EXPORT_FAILED",
    "PANDOC_MISSING",
    "CANCELLED",
    "UNKNOWN",
];

/// 可跨 IPC 传输的应用错误。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl AppError {
    /// 构造带稳定错误码的错误，自动补齐可重试标记。
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        let retryable = matches!(code, "PROVIDER_TIMEOUT" | "PROVIDER_RATE_LIMIT");
        Self {
            code: code.to_string(),
            message: message.into(),
            retryable,
            details: None,
        }
    }

    /// 附加脱敏后的技术细节。
    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("INVALID_INPUT", message)
    }

    pub fn out_of_scope(message: impl Into<String>) -> Self {
        Self::new("OUT_OF_SCOPE", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("FILE_NOT_FOUND", message)
    }

    pub fn save_failed(message: impl Into<String>) -> Self {
        Self::new("SAVE_FAILED", message)
    }

    pub fn file_exists(message: impl Into<String>) -> Self {
        Self::new("FILE_EXISTS", message)
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for AppError {}

impl From<std::io::Error> for AppError {
    fn from(error: std::io::Error) -> Self {
        let code = match error.kind() {
            std::io::ErrorKind::NotFound => "FILE_NOT_FOUND",
            std::io::ErrorKind::AlreadyExists => "FILE_EXISTS",
            _ => "SAVE_FAILED",
        };
        Self::new(code, "文件操作失败。").with_details(error.to_string())
    }
}

/// 命令统一返回类型。
pub type AppResult<T> = Result<T, AppError>;
