// 後続タスク（ステータスバー等）で全フィールド・バリアントが使用される
#![allow(dead_code)]

use std::fmt;

/// Failure of an action explicitly triggered by the user, shown in a modal
/// dialog until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionError {
    pub source: ErrorSource,
    pub summary: String,
    pub details: String,
}

impl ActionError {
    pub fn new(
        source: ErrorSource,
        summary: impl fmt::Display,
        details: impl fmt::Display,
    ) -> Self {
        Self {
            source,
            summary: summary.to_string(),
            details: details.to_string(),
        }
    }
}

/// Notification emitted in the background, shown on the status line and
/// recorded in notification history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundError {
    pub source: ErrorSource,
    pub message: String,
}

impl BackgroundError {
    pub fn new(source: ErrorSource, message: impl fmt::Display) -> Self {
        Self {
            source,
            message: message.to_string(),
        }
    }

    pub fn from_anyhow(source: ErrorSource, err: &anyhow::Error) -> Self {
        Self {
            source,
            message: format!("{:#}", err),
        }
    }
}

/// Application-level error or notification sent to the UI via `Message::Error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyError {
    Action(ActionError),
    Background(BackgroundError),
}

impl NotifyError {
    pub fn action(
        source: ErrorSource,
        summary: impl fmt::Display,
        details: impl fmt::Display,
    ) -> Self {
        Self::Action(ActionError::new(source, summary, details))
    }

    pub fn background(source: ErrorSource, message: impl fmt::Display) -> Self {
        Self::Background(BackgroundError::new(source, message))
    }

    pub fn background_from_anyhow(source: ErrorSource, err: &anyhow::Error) -> Self {
        Self::Background(BackgroundError::from_anyhow(source, err))
    }
}

/// エラーの発生源
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorSource {
    /// Pod feature (一覧取得等)
    Pod,
    /// ログストリーミング
    Log,
    /// ConfigMap/Secret feature
    Config,
    /// Service/Ingress 等ネットワーク feature
    Network,
    /// Kubernetes Event feature
    Event,
    /// API リソース検出 (api_resources feature)
    Api,
    /// YAML 表示 feature
    Yaml,
    /// kubeconfig コンテキスト操作
    Context,
    /// Namespace 切替・検証
    Namespace,
    /// ワーカープロセス自体のクラッシュ
    Worker,
}

impl fmt::Display for ErrorSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pod => write!(f, "Pod"),
            Self::Log => write!(f, "Log"),
            Self::Config => write!(f, "Config"),
            Self::Network => write!(f, "Network"),
            Self::Event => write!(f, "Event"),
            Self::Api => write!(f, "Api"),
            Self::Yaml => write!(f, "Yaml"),
            Self::Context => write!(f, "Context"),
            Self::Namespace => write!(f, "Namespace"),
            Self::Worker => write!(f, "Worker"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_error_new() {
        let err = ActionError::new(ErrorSource::Context, "Switch failed", "auth error");
        assert_eq!(err.source, ErrorSource::Context);
        assert_eq!(err.summary, "Switch failed");
        assert_eq!(err.details, "auth error");

        let wrapped = NotifyError::action(ErrorSource::Context, "Switch failed", "auth error");
        assert_eq!(wrapped, NotifyError::Action(err));
    }

    #[test]
    fn background_error_new() {
        let err = BackgroundError::new(ErrorSource::Pod, "test error");
        assert_eq!(err.message, "test error");
        assert_eq!(err.source, ErrorSource::Pod);

        let wrapped = NotifyError::background(ErrorSource::Pod, "test error");
        assert_eq!(wrapped, NotifyError::Background(err));
    }

    #[test]
    fn background_error_from_anyhow() {
        let anyhow_err = anyhow::anyhow!("root cause").context("operation failed");
        let err = BackgroundError::from_anyhow(ErrorSource::Worker, &anyhow_err);
        assert_eq!(err.source, ErrorSource::Worker);
        assert!(err.message.contains("operation failed"));
        assert!(err.message.contains("root cause"));

        let wrapped = NotifyError::background_from_anyhow(ErrorSource::Worker, &anyhow_err);
        assert_eq!(wrapped, NotifyError::Background(err));
    }

    #[test]
    fn error_source_display() {
        assert_eq!(ErrorSource::Pod.to_string(), "Pod");
        assert_eq!(ErrorSource::Namespace.to_string(), "Namespace");
        assert_eq!(ErrorSource::Worker.to_string(), "Worker");
    }
}
