use std::{ops::Deref, path::PathBuf};

use anyhow::{anyhow, Result};
use kube::config::{Kubeconfig, KubeconfigError};

use crate::features::{
    api_resources::kube::ApiConfig,
    config::ConfigColumns,
    event::kube::EventConfig,
    network::NetworkColumns,
    node::kube::NodeConfig,
    pod::kube::PodConfig,
};

use super::{ApisConfig, TargetNamespaces, YamlConfig};

#[derive(Debug, Clone)]
pub struct KubeWorkerConfig {
    pub kubeconfig: Option<PathBuf>,
    pub target_namespaces: Option<TargetNamespaces>,
    pub context: Option<String>,
    pub all_namespaces: bool,
    pub fallback_namespaces: Option<Vec<String>>,
    pub pod_config: PodConfig,
    pub node_config: NodeConfig,
    pub event_config: EventConfig,
    pub api_config: ApiConfig,
    pub apis_config: ApisConfig,
    pub yaml_config: YamlConfig,
    pub default_config_columns: ConfigColumns,
    pub default_network_columns: NetworkColumns,
    /// リソース一覧をポーリングする間隔。0 にすると tokio の interval が
    /// パニックするため、コンフィグ読み込み時に 1 以上であることを検証する。
    pub poll_interval: std::time::Duration,
}

impl Default for KubeWorkerConfig {
    fn default() -> Self {
        Self {
            kubeconfig: None,
            target_namespaces: None,
            context: None,
            all_namespaces: false,
            fallback_namespaces: None,
            pod_config: PodConfig::default(),
            node_config: NodeConfig::default(),
            event_config: EventConfig::default(),
            api_config: ApiConfig::default(),
            apis_config: ApisConfig::default(),
            yaml_config: YamlConfig::default(),
            default_config_columns: ConfigColumns::default(),
            default_network_columns: NetworkColumns::default(),
            poll_interval: std::time::Duration::from_secs(1),
        }
    }
}

pub struct Context(String);

impl Deref for Context {
    type Target = String;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Context {
    pub fn try_from(kubeconfig: &Kubeconfig, context: Option<String>) -> Result<Self> {
        let context = if let Some(context) = context {
            kubeconfig
                .contexts
                .iter()
                .find_map(|ctx| {
                    if ctx.name == context {
                        Some(ctx.name.to_string())
                    } else {
                        None
                    }
                })
                .ok_or_else(|| anyhow!(format!("Cannot find context {}", context)))?
        } else if let Some(current_context) = &kubeconfig.current_context {
            current_context.to_string()
        } else {
            kubeconfig
                .contexts
                .first()
                .ok_or_else(|| anyhow!("Empty contexts"))?
                .name
                .to_string()
        };

        Ok(Self(context))
    }
}

pub fn read_kubeconfig(kubeconfig: Option<PathBuf>) -> Result<Kubeconfig, KubeconfigError> {
    if let Some(path) = kubeconfig {
        Kubeconfig::read_from(path)
    } else {
        Kubeconfig::read()
    }
}
