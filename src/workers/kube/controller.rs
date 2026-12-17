use std::{sync::Arc, time::Duration};

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use crossbeam::channel::{Receiver, Sender};
use k8s_openapi::api::core::v1::Namespace;
use kube::{api::ListParams, config::Kubeconfig, Api, ResourceExt as _};
use ratatui::style::{Color, Style};
use tokio::{
    sync::RwLock,
    task::{self, AbortHandle},
};

use crate::{
    error::{ActionError, ErrorSource, NotifyError},
    features::{
        api_resources::{
            kube::{ApiConfig, ApiPoller, ApiResource, ApiResources, SharedApiResources},
            message::{ApiMessage, ApiRequest, ApiResponse},
        },
        config::{
            kube::{ConfigPoller, ConfigsDataWorker},
            message::ConfigMessage,
            ConfigColumns,
        },
        context::message::{ContextMessage, ContextRequest, ContextResponse},
        event::kube::{EventConfig, EventPoller},
        get::{kube::yaml::GetYamlWorker, message::GetMessage},
        namespace::message::{NamespaceMessage, NamespaceRequest, NamespaceResponse},
        network::{
            kube::{NetworkDescriptionWorker, NetworkPoller},
            message::NetworkMessage,
            NetworkColumns,
        },
        node::{
            kube::{NodeConfig, NodeDetailWorker, NodePoller, SharedNodeColumns, SharedNodeFilter},
            message::{NodeDetailMessage, NodeMessage},
        },
        pod::{
            kube::{LogConfig, LogWorker, PodConfig, PodPoller},
            message::{LogMessage, PodMessage},
            PodColumns,
        },
        yaml::{
            kube::{FetchResourceList, YamlWorker},
            message::{YamlMessage, YamlRequest, YamlResponse},
        },
        StyledApiResource,
    },
    kube::KubeClient,
    logger,
    message::Message,
    workers::kube::message::Kube,
};

use super::{
    config::{read_kubeconfig, Context, KubeWorkerConfig},
    store::{KubeState, KubeStore},
    worker::Worker,
    InfiniteWorker as _,
};

pub type TargetNamespaces = Vec<String>;
pub type SharedTargetNamespaces = Arc<RwLock<TargetNamespaces>>;

pub type TargetApiResources = Vec<ApiResource>;
pub type SharedTargetApiResources = Arc<RwLock<TargetApiResources>>;

pub type StyledTargetApiResources = Vec<StyledApiResource>;

pub type SharedPodColumns = Arc<RwLock<PodColumns>>;
pub type SharedPodFilter = Arc<RwLock<Option<String>>>;
pub type SharedConfigFilter = Arc<RwLock<Option<String>>>;
pub type SharedConfigColumns = Arc<RwLock<ConfigColumns>>;
pub type SharedNetworkFilter = Arc<RwLock<Option<String>>>;
pub type SharedNetworkColumns = Arc<RwLock<NetworkColumns>>;

/// APIタブのダイアログで表示されるAPIリソースのスタイル設定
#[derive(Debug, Clone)]
pub struct ApisConfig {
    pub preferred_version_or_latest: Style,
    pub other_version: Style,
}

impl Default for ApisConfig {
    fn default() -> Self {
        Self {
            preferred_version_or_latest: Style::default(),
            other_version: Style::default().fg(Color::DarkGray),
        }
    }
}

/// Yamlタブのダイアログで表示されるAPIリソースのスタイル設定
#[derive(Debug, Clone)]
pub struct YamlConfig {
    pub preferred_version_or_latest: Style,
    pub other_version: Style,
}

impl Default for YamlConfig {
    fn default() -> Self {
        Self {
            preferred_version_or_latest: Style::default(),
            other_version: Style::default().fg(Color::DarkGray),
        }
    }
}

// target_api_resourcesとapis_configからStyledTargetApiResourcesを生成する
pub fn styled_target_api_resources(
    target_api_resources: &TargetApiResources,
    preferred_version_or_latest: Style,
    other_version: Style,
) -> StyledTargetApiResources {
    target_api_resources
        .iter()
        .map(|api| {
            let style = if api.is_api() || api.is_preferred_version() {
                preferred_version_or_latest
            } else {
                other_version
            };

            StyledApiResource::new(api.clone(), style)
        })
        .collect()
}

async fn fetch_all_namespaces(client: KubeClient) -> Result<Vec<String>> {
    let namespaces: Api<Namespace> = Api::all(client.as_client().clone());
    let lp = ListParams::default();
    let ns_list = namespaces.list(&lp).await?;

    Ok(ns_list.iter().map(|ns| ns.name_any()).collect())
}

/// Builds the user-facing [`ActionError`] for a failed context switch.
fn context_switch_action_error(
    target_context: &str,
    current_context: &str,
    err: &anyhow::Error,
) -> ActionError {
    ActionError::new(
        ErrorSource::Context,
        format!(
            "Failed to switch to context \"{target_context}\". Still using \"{current_context}\"."
        ),
        trimmed_error_message(err),
    )
}

/// Builds the user-facing [`ActionError`] when fetching the resource list for a
/// selected YAML kind fails.
fn yaml_resource_list_action_error(resource: &ApiResource, err: &anyhow::Error) -> ActionError {
    ActionError::new(
        ErrorSource::Yaml,
        format!("Failed to fetch resources for \"{resource}\"."),
        trimmed_error_message(err),
    )
}

/// User-readable summary of an error chain.
///
/// Exec-auth failures from kube-rs embed the whole command invocation
/// (including the `KUBERNETES_EXEC_INFO` blob) and a debug-formatted
/// `std::process::Output`, which is unreadable in the UI. For exec plugin
/// failures, surface the plugin's stderr, since that is where plugins print
/// the actionable message (e.g. "please run `gcloud auth login`"). When the
/// plugin wrote nothing to stderr, fall back to its stdout and finally to the
/// exit status, so the raw command line is never shown. Anything else falls
/// back to the anyhow error chain.
///
/// The `AuthError` is looked up directly rather than through `kube::Error`,
/// because its wrapper differs by path: building a client returns
/// `kube::Error::Auth`, while a token refresh during a request returns
/// `kube::Error::Service` wrapping the `AuthError`.
fn trimmed_error_message(err: &anyhow::Error) -> String {
    for cause in err.chain() {
        if let Some(kube::client::AuthError::AuthExecRun { status, out, .. }) =
            cause.downcast_ref::<kube::client::AuthError>()
        {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stderr = stderr.trim();

            if !stderr.is_empty() {
                return stderr.to_string();
            }

            let stdout = String::from_utf8_lossy(&out.stdout);
            let stdout = stdout.trim();

            if !stdout.is_empty() {
                return stdout.to_string();
            }

            return format!("auth exec command failed with {status}");
        }
    }

    format!("{err:#}")
}

#[derive(Clone)]
pub struct ChangedContext {
    /// 切り替え後のコンテキスト
    pub target_context: String,

    /// 切り替え後のターゲットネームスペース
    pub target_namespaces: Option<TargetNamespaces>,
}

pub struct KubeController {
    tx: Sender<Message>,
    rx: Receiver<Message>,
    kubeconfig: Kubeconfig,
    context: String,
    store: KubeStore,
    fallback_namespaces: Option<Vec<String>>,
    pod_config: PodConfig,
    node_config: NodeConfig,
    event_config: EventConfig,
    api_config: ApiConfig,
    apis_config: ApisConfig,
    yaml_config: YamlConfig,
    default_config_columns: ConfigColumns,
    default_network_columns: NetworkColumns,
}

impl KubeController {
    pub async fn new(
        tx: Sender<Message>,
        rx: Receiver<Message>,
        config: KubeWorkerConfig,
    ) -> Result<Self> {
        let KubeWorkerConfig {
            kubeconfig,
            target_namespaces,
            context,
            all_namespaces,
            fallback_namespaces,
            pod_config,
            node_config,
            event_config,
            api_config,
            apis_config,
            yaml_config,
            default_config_columns,
            default_network_columns,
        } = config;

        let kubeconfig = read_kubeconfig(kubeconfig)?;

        let context = Context::try_from(&kubeconfig, context)?;

        let mut store =
            KubeStore::try_from_kubeconfig_with_context(kubeconfig.clone(), context.as_str())
                .await?;

        let KubeState {
            client: state_client,
            target_namespaces: state_of_target_namespaces,
            ..
        } = store.get_mut(&context)?;

        if let Some(namespaces) = target_namespaces {
            *state_of_target_namespaces = namespaces;
        }

        if all_namespaces {
            let target_namespaces = fetch_all_namespaces(state_client.clone()).await?;

            *state_of_target_namespaces = target_namespaces;
        }

        Ok(Self {
            tx,
            rx,
            kubeconfig,
            context: context.to_string(),
            store,
            fallback_namespaces,
            pod_config,
            node_config,
            event_config,
            api_config,
            apis_config,
            yaml_config,
            default_config_columns,
            default_network_columns,
        })
    }

    pub async fn run(self) -> Result<()> {
        let Self {
            tx,
            rx,
            kubeconfig,
            mut context,
            mut store,
            fallback_namespaces,
            pod_config,
            node_config,
            event_config,
            api_config,
            apis_config,
            yaml_config,
            default_config_columns,
            default_network_columns,
        } = self;

        let mut override_namespaces: Option<Vec<String>> = None;

        // Context we were running on before the latest switch request.
        // Used to roll back when building the client for the new context fails
        // (e.g. expired exec-auth credentials). `None` until the first switch,
        // so startup failures remain fatal.
        let mut previous_context: Option<String> = None;

        loop {
            if let Err(err) = store.ensure_context(&kubeconfig, &context).await {
                match previous_context.take() {
                    Some(prev) => {
                        // Build the user-facing message before wrapping the
                        // error, or the context prefix ends up duplicated in
                        // the fallback chain output.
                        let action_error = context_switch_action_error(&context, &prev, &err);

                        let err =
                            err.context(format!("Failed to initialize context \"{context}\""));

                        logger!(warn, "{err:#}");

                        let _ = tx.send(Message::Error(NotifyError::Action(action_error)));

                        context = prev;
                        override_namespaces = None;

                        continue;
                    }
                    None => {
                        return Err(err).context("Failed to initialize context");
                    }
                }
            }

            // The client for the current context is ready, so there is no
            // in-flight switch left to roll back.
            previous_context = None;

            let KubeState {
                client,
                target_namespaces: mut stored_target_namespaces,
                target_api_resources: stored_target_api_resources,
            } = store.get(&context)?.clone();

            if let Some(mut override_namespaces) = override_namespaces.take() {
                // The client can be served from the store cache even when its
                // credentials have since expired, so this fetch may fail (e.g.
                // switching with Ctrl-Space to a cached but unreachable
                // context). Falling back to the stored namespaces keeps the app
                // running; the pollers surface the auth failure per widget.
                let fetched_namespaces = match fetch_all_namespaces(client.clone()).await {
                    Ok(namespaces) => Some(namespaces),
                    Err(err) => {
                        crate::logger!(warn, "Failed to fetch namespaces: {err:#}. Falling back to stored namespaces: {stored_target_namespaces:?}");
                        let _ = tx.send(Message::Error(NotifyError::background(
                            ErrorSource::Namespace,
                            format!(
                                "Failed to fetch namespaces: {}, using stored namespaces",
                                trimmed_error_message(&err)
                            ),
                        )));
                        None
                    }
                };

                if let Some(fetched_namespaces) = fetched_namespaces {
                    let found_namespaces: Vec<_> = override_namespaces
                        .extract_if(.., |ns| fetched_namespaces.contains(ns))
                        .collect();

                    let not_found_namespaces: Vec<_> = override_namespaces;

                    if found_namespaces.is_empty() {
                        // まったく存在しない場合：ストアにフォールバック
                        crate::logger!(warn, "No namespaces found: {not_found_namespaces:?}. Falling back to stored namespaces: {stored_target_namespaces:?}");
                        let _ = tx.send(Message::Error(NotifyError::background(
                            ErrorSource::Namespace,
                            format!(
                                "Namespaces {:?} not found, using stored namespaces",
                                not_found_namespaces
                            ),
                        )));
                        // stored_target_namespaces はそのまま（ストアの値を使用）
                    } else {
                        // 一部またはすべて存在する場合：存在するもののみを使用
                        if !not_found_namespaces.is_empty() {
                            crate::logger!(warn, "Some namespaces not found: {not_found_namespaces:?}. Using available namespaces: {found_namespaces:?}");
                            let _ = tx.send(Message::Error(NotifyError::background(
                                ErrorSource::Namespace,
                                format!(
                                    "Some namespaces not found: {:?}, using: {:?}",
                                    not_found_namespaces, found_namespaces
                                ),
                            )));
                        } else {
                            crate::logger!(info, "Using namespaces: {found_namespaces:?}");
                        }
                        stored_target_namespaces = found_namespaces;
                    }
                }
            }

            tx.send(Message::Kube(Kube::RestoreContext {
                context: context.to_string(),
                namespaces: stored_target_namespaces.to_vec(),
            }))?;

            tx.send(Message::Kube(Kube::RestoreAPIs(
                styled_target_api_resources(
                    &stored_target_api_resources,
                    apis_config.preferred_version_or_latest,
                    apis_config.other_version,
                ),
            )))?;

            let shared_target_namespaces = Arc::new(RwLock::new(stored_target_namespaces.to_vec()));
            let shared_target_api_resources =
                Arc::new(RwLock::new(stored_target_api_resources.to_vec()));
            let shared_api_resources = ApiResources::shared();
            let shared_pod_columns = Arc::new(RwLock::new(
                pod_config.default_columns.clone().unwrap_or_default(),
            ));
            let shared_pod_filter: SharedPodFilter = Arc::new(RwLock::new(None));

            let shared_node_columns = Arc::new(RwLock::new(
                node_config.default_columns.clone().unwrap_or_default(),
            ));
            let shared_node_filter: SharedNodeFilter = Arc::new(RwLock::new(None));
            let shared_config_filter: SharedConfigFilter = Arc::new(RwLock::new(None));
            let shared_config_columns: SharedConfigColumns =
                Arc::new(RwLock::new(default_config_columns.clone()));
            let shared_network_filter: SharedNetworkFilter = Arc::new(RwLock::new(None));
            let shared_network_columns: SharedNetworkColumns =
                Arc::new(RwLock::new(default_network_columns.clone()));

            let contexts = kubeconfig
                .contexts
                .iter()
                .map(|ctx| ctx.name.to_string())
                .collect();

            let event_controller_args = EventControllerArgs {
                shared_target_namespaces: shared_target_namespaces.clone(),
                kube_client: client.clone(),
                tx: tx.clone(),
                rx: rx.clone(),
                contexts,
                shared_target_api_resources: shared_target_api_resources.clone(),
                shared_api_resources: shared_api_resources.clone(),
                shared_pod_columns: shared_pod_columns.clone(),
                shared_pod_filter: shared_pod_filter.clone(),
                shared_node_columns: shared_node_columns.clone(),
                shared_node_filter: shared_node_filter.clone(),
                shared_config_filter: shared_config_filter.clone(),
                shared_config_columns: shared_config_columns.clone(),
                shared_network_filter: shared_network_filter.clone(),
                shared_network_columns: shared_network_columns.clone(),
                apis_config: apis_config.clone(),
                yaml_config: yaml_config.clone(),
                fallback_namespaces: fallback_namespaces.clone(),
            };

            let event_controller_handle = EventController::new(event_controller_args).spawn();

            let pod_handle = PodPoller::new(
                tx.clone(),
                shared_target_namespaces.clone(),
                shared_pod_columns.clone(),
                shared_pod_filter.clone(),
                client.clone(),
                pod_config.clone(),
            )
            .spawn();

            let node_handle = NodePoller::new(
                tx.clone(),
                shared_node_columns.clone(),
                shared_node_filter.clone(),
                client.clone(),
            )
            .spawn();

            let config_handle = ConfigPoller::new(
                tx.clone(),
                shared_target_namespaces.clone(),
                shared_config_columns.clone(),
                shared_config_filter.clone(),
                client.clone(),
            )
            .spawn();

            let network_handle = NetworkPoller::new(
                tx.clone(),
                shared_target_namespaces.clone(),
                shared_network_columns.clone(),
                shared_network_filter.clone(),
                client.clone(),
                shared_api_resources.clone(),
            )
            .spawn();

            let event_handle = EventPoller::new(
                tx.clone(),
                shared_target_namespaces.clone(),
                client.clone(),
                event_config.clone(),
            )
            .spawn();

            let api_handle = ApiPoller::new(
                tx.clone(),
                shared_target_namespaces.clone(),
                client.clone(),
                shared_target_api_resources.clone(),
                shared_api_resources,
                api_config.clone(),
            )
            .spawn();

            let poller_handles = vec![
                pod_handle,
                node_handle,
                config_handle,
                network_handle,
                event_handle,
                api_handle,
            ];

            let result = event_controller_handle.await;

            for h in &poller_handles {
                h.abort();
            }

            match result {
                Ok(ChangedContext {
                    target_context,
                    target_namespaces,
                }) => {
                    let shared_target_namespaces = shared_target_namespaces.read().await;
                    let shared_api_resources = shared_target_api_resources.read().await;

                    store.insert(
                        context.to_string(),
                        KubeState::new(
                            client.clone(),
                            shared_target_namespaces.to_vec(),
                            shared_api_resources.to_vec(),
                        ),
                    );

                    previous_context = Some(std::mem::replace(&mut context, target_context));

                    if let Some(ns) = target_namespaces {
                        override_namespaces = Some(ns);
                    }
                }
                Err(e) => {
                    tx.send(Message::Error(NotifyError::background_from_anyhow(
                        ErrorSource::Worker,
                        &anyhow::Error::from(e).context("KubeProcess Error"),
                    )))?;
                }
            }
        }
    }
}

struct EventControllerArgs {
    shared_target_namespaces: SharedTargetNamespaces,
    kube_client: KubeClient,
    tx: Sender<Message>,
    rx: Receiver<Message>,
    contexts: Vec<String>,
    shared_target_api_resources: SharedTargetApiResources,
    shared_api_resources: SharedApiResources,
    shared_pod_columns: SharedPodColumns,
    shared_pod_filter: SharedPodFilter,
    shared_node_columns: SharedNodeColumns,
    shared_node_filter: SharedNodeFilter,
    shared_config_filter: SharedConfigFilter,
    shared_config_columns: SharedConfigColumns,
    shared_network_filter: SharedNetworkFilter,
    shared_network_columns: SharedNetworkColumns,
    apis_config: ApisConfig,
    yaml_config: YamlConfig,
    fallback_namespaces: Option<Vec<String>>,
}

#[derive(Clone)]
struct EventController {
    shared_target_namespaces: SharedTargetNamespaces,
    kube_client: KubeClient,
    tx: Sender<Message>,
    rx: Receiver<Message>,
    contexts: Vec<String>,
    shared_target_api_resources: SharedTargetApiResources,
    shared_api_resources: SharedApiResources,
    shared_pod_columns: SharedPodColumns,
    shared_pod_filter: SharedPodFilter,
    shared_node_columns: SharedNodeColumns,
    shared_node_filter: SharedNodeFilter,
    shared_config_filter: SharedConfigFilter,
    shared_config_columns: SharedConfigColumns,
    shared_network_filter: SharedNetworkFilter,
    shared_network_columns: SharedNetworkColumns,
    apis_config: ApisConfig,
    yaml_config: YamlConfig,
    fallback_namespaces: Option<Vec<String>>,
}

impl EventController {
    fn new(args: EventControllerArgs) -> Self {
        Self {
            shared_target_namespaces: args.shared_target_namespaces,
            kube_client: args.kube_client,
            tx: args.tx,
            rx: args.rx,
            contexts: args.contexts,
            shared_target_api_resources: args.shared_target_api_resources,
            shared_api_resources: args.shared_api_resources,
            shared_pod_columns: args.shared_pod_columns,
            shared_pod_filter: args.shared_pod_filter,
            shared_node_columns: args.shared_node_columns,
            shared_node_filter: args.shared_node_filter,
            shared_config_filter: args.shared_config_filter,
            shared_config_columns: args.shared_config_columns,
            shared_network_filter: args.shared_network_filter,
            shared_network_columns: args.shared_network_columns,
            apis_config: args.apis_config,
            yaml_config: args.yaml_config,
            fallback_namespaces: args.fallback_namespaces,
        }
    }
}

struct LogHandle {
    handler: AbortHandle,
    config: LogConfig,
}

impl LogHandle {
    fn abort(&self) {
        self.handler.abort();
    }

    fn toggle_json_pretty_print(&mut self, tx: Sender<Message>, client: KubeClient) {
        self.abort();

        self.config.json_pretty_print = !self.config.json_pretty_print;

        self.handler = LogWorker::new(tx, client, self.config.clone()).spawn();
    }
}

#[async_trait]
impl Worker for EventController {
    type Output = ChangedContext;

    async fn run(&self) -> Self::Output {
        let mut log_handler: Option<LogHandle> = None;
        let mut config_handler: Option<AbortHandle> = None;
        let mut network_handler: Option<AbortHandle> = None;
        let mut node_detail_handler: Option<AbortHandle> = None;
        let mut yaml_handler: Option<AbortHandle> = None;
        let mut get_handler: Option<AbortHandle> = None;

        let EventController {
            shared_target_namespaces,
            kube_client,
            tx,
            rx,
            contexts,
            shared_target_api_resources,
            shared_api_resources,
            shared_pod_columns,
            shared_pod_filter,
            shared_node_columns,
            shared_node_filter,
            shared_config_filter,
            shared_config_columns,
            shared_network_filter,
            shared_network_columns,
            apis_config,
            yaml_config,
            fallback_namespaces,
        } = self;

        loop {
            let rx = rx.clone();
            let tx = tx.clone();

            let task = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(1)));

            let Ok(recv) = task.await else { continue };

            match recv {
                Ok(Message::Kube(ev)) => {
                    match ev {
                        Kube::Namespace(NamespaceMessage::Request(req)) => {
                            match req {
                                NamespaceRequest::Get => {
                                    let ns = fetch_all_namespaces(kube_client.clone()).await;
                                    match ns {
                                        Ok(namespaces) => {
                                            tx.send(NamespaceResponse::Get(Ok(namespaces)).into())
                                                .expect("Failed to send NamespaceResponse::Get");
                                        }
                                        Err(err) => {
                                            match fallback_namespaces {
                                                Some(fb) => {
                                                    crate::logger!(info, "Namespace API fetch failed, using {} fallback namespaces from config: {:?}", fb.len(), err);
                                                    tx.send(NamespaceResponse::GetFallback(fb.clone()).into())
                                                .expect("Failed to send NamespaceResponse::GetFallback");
                                                }
                                                None => {
                                                    tx.send(NamespaceResponse::Get(Err(err)).into())
                                                .expect("Failed to send NamespaceResponse::Get");
                                                }
                                            }
                                        }
                                    }
                                }
                                NamespaceRequest::Set(req) => {
                                    {
                                        let mut target_namespaces =
                                            shared_target_namespaces.write().await;
                                        *target_namespaces = req.clone();
                                    }

                                    if let Some(handler) = log_handler {
                                        handler.abort();
                                        log_handler = None;
                                    }

                                    if let Some(handler) = config_handler {
                                        handler.abort();
                                        config_handler = None;
                                    }

                                    if let Some(handler) = network_handler {
                                        handler.abort();
                                        network_handler = None;
                                    }

                                    if let Some(handler) = node_detail_handler {
                                        handler.abort();
                                        node_detail_handler = None;
                                    }

                                    if let Some(handler) = yaml_handler {
                                        handler.abort();
                                        yaml_handler = None;
                                    }

                                    if let Some(handler) = get_handler {
                                        handler.abort();
                                        get_handler = None;
                                    }

                                    tx.send(NamespaceResponse::Set(req).into())
                                        .expect("Failed to send NamespaceResponse:Set");
                                }
                            }
                        }

                        Kube::Pod(PodMessage::Request(req)) => {
                            let mut pod_columns = shared_pod_columns.write().await;
                            *pod_columns = req;

                            logger!(info, "Pod columns updated: {:#?}", pod_columns);
                        }

                        Kube::Pod(PodMessage::Filter(sel)) => {
                            *shared_pod_filter.write().await = sel;
                        }

                        Kube::Node(NodeMessage::Request(req)) => {
                            let mut node_columns = shared_node_columns.write().await;
                            *node_columns = req;

                            logger!(info, "Node columns updated: {:#?}", node_columns);
                        }

                        Kube::Node(NodeMessage::Filter(sel)) => {
                            *shared_node_filter.write().await = sel;
                        }

                        Kube::Log(LogMessage::Request(req)) => {
                            if let Some(handler) = log_handler {
                                handler.abort();
                            }

                            let abort_handle =
                                LogWorker::new(tx, kube_client.clone(), req.clone()).spawn();

                            log_handler = Some(LogHandle {
                                handler: abort_handle,
                                config: req,
                            });

                            task::yield_now().await;
                        }

                        Kube::Log(LogMessage::ToggleJsonPrettyPrint) => {
                            if let Some(ref mut handler) = log_handler {
                                handler.toggle_json_pretty_print(tx.clone(), kube_client.clone());
                                task::yield_now().await;
                            }
                        }

                        Kube::Config(ConfigMessage::Request(req)) => {
                            if let Some(handler) = config_handler {
                                handler.abort();
                            }

                            config_handler =
                                Some(ConfigsDataWorker::new(tx, kube_client.clone(), req).spawn());

                            task::yield_now().await;
                        }

                        Kube::Config(ConfigMessage::Filter(sel)) => {
                            *shared_config_filter.write().await = sel;
                        }

                        Kube::Config(ConfigMessage::ColumnsRequest(columns)) => {
                            *shared_config_columns.write().await = columns;
                        }

                        Kube::Api(ApiMessage::Request(req)) => {
                            use ApiRequest::*;
                            match req {
                                Get => {
                                    let api_resources = shared_api_resources.read().await;
                                    let styled_api_resources = styled_target_api_resources(
                                        &api_resources,
                                        apis_config.preferred_version_or_latest,
                                        apis_config.other_version,
                                    );
                                    tx.send(ApiResponse::Get(Ok(styled_api_resources)).into())
                                        .expect("Failed to send ApiResponse::Get");
                                }
                                Set(req) => {
                                    let mut target_api_resources =
                                        shared_target_api_resources.write().await;
                                    *target_api_resources = req.clone();
                                }
                            }
                        }

                        Kube::Context(ContextMessage::Request(req)) => {
                            match req {
                                ContextRequest::Get => {
                                    tx.send(ContextResponse::Get(contexts.to_vec()).into())
                                        .expect("Failed to send ContextResponse::Get")
                                }
                                ContextRequest::Set {
                                    name,
                                    keep_namespace,
                                } => {
                                    if let Some(h) = log_handler {
                                        h.abort();
                                    }

                                    if let Some(h) = config_handler {
                                        h.abort();
                                    }

                                    if let Some(h) = network_handler {
                                        h.abort();
                                    }

                                    if let Some(h) = node_detail_handler {
                                        h.abort();
                                    }

                                    if let Some(h) = yaml_handler {
                                        h.abort();
                                    }

                                    if let Some(h) = get_handler {
                                        h.abort();
                                    }

                                    let target_namespaces = if keep_namespace {
                                        Some(shared_target_namespaces.read().await.to_vec())
                                    } else {
                                        None
                                    };

                                    return ChangedContext {
                                        target_context: name.clone(),
                                        target_namespaces,
                                    };
                                }
                            }
                        }

                        Kube::Yaml(YamlMessage::Request(ev)) => {
                            use YamlRequest::*;
                            match ev {
                                APIs => {
                                    let api_resources = shared_api_resources.read().await;

                                    let ret = styled_target_api_resources(
                                        &api_resources,
                                        yaml_config.preferred_version_or_latest,
                                        yaml_config.other_version,
                                    );

                                    logger!(info, "APIs: {:#?}", ret);

                                    tx.send(YamlResponse::APIs(Ok(ret)).into())
                                        .expect("Failed to send YamlResponse::Apis");
                                }
                                Resource(req) => {
                                    let api_resources = shared_api_resources.read().await;
                                    let target_namespaces = shared_target_namespaces.read().await;

                                    let fetched_data = FetchResourceList::new(
                                        kube_client,
                                        req.clone(),
                                        &api_resources,
                                        &target_namespaces,
                                    )
                                    .fetch()
                                    .await;

                                    match fetched_data {
                                        Ok(list) => {
                                            tx.send(YamlResponse::Resource(list).into())
                                                .expect("Failed to send YamlResponse::Resource");
                                        }
                                        Err(err) => {
                                            logger!(
                                                warn,
                                                "Failed to fetch resources for \"{req}\": {err:#}"
                                            );
                                            let action_error =
                                                yaml_resource_list_action_error(&req, &err);
                                            let _ = tx.send(Message::Error(NotifyError::Action(
                                                action_error,
                                            )));
                                        }
                                    }
                                }
                                Yaml(req) => {
                                    if let Some(handler) = yaml_handler {
                                        handler.abort();
                                    }

                                    yaml_handler = Some(
                                        YamlWorker::new(
                                            tx,
                                            kube_client.clone(),
                                            shared_api_resources.clone(),
                                            req,
                                        )
                                        .spawn(),
                                    );

                                    task::yield_now().await;
                                }
                            }
                        }

                        Kube::Get(GetMessage::Request(req)) => {
                            if let Some(handler) = get_handler {
                                handler.abort();
                            }

                            get_handler =
                                Some(GetYamlWorker::new(tx, kube_client.clone(), req).spawn());

                            task::yield_now().await;
                        }

                        Kube::Network(NetworkMessage::Request(req)) => {
                            if let Some(handler) = network_handler {
                                handler.abort();
                            }

                            network_handler = Some(
                                NetworkDescriptionWorker::new(
                                    tx,
                                    kube_client.clone(),
                                    req,
                                    shared_api_resources.clone(),
                                )
                                .spawn(),
                            );

                            task::yield_now().await;
                        }

                        Kube::Network(NetworkMessage::Filter(sel)) => {
                            *shared_network_filter.write().await = sel;
                        }

                        Kube::Network(NetworkMessage::ColumnsRequest(columns)) => {
                            *shared_network_columns.write().await = columns;
                        }

                        Kube::NodeDetail(NodeDetailMessage::Request { name }) => {
                            if let Some(handler) = node_detail_handler {
                                handler.abort();
                            }

                            node_detail_handler = Some(
                                NodeDetailWorker::new(tx.clone(), kube_client.clone(), name)
                                    .spawn(),
                            );

                            task::yield_now().await;
                        }
                        _ => unreachable!(),
                    }
                }
                Ok(_) => unreachable!(),
                Err(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use indoc::indoc;

    use super::*;

    const CONFIG: &str = indoc! {
        r#"
            apiVersion: v1
            clusters:
              - cluster:
                  certificate-authority-data: ""
                  server: https://192.168.0.1
                name: cluster-1
              - cluster:
                  certificate-authority-data: ""
                  server: https://192.168.0.2
                name: cluster-2
              - cluster:
                  certificate-authority-data: ""
                  server: https://192.168.0.3
                name: cluster-3
            contexts:
              - context:
                  cluster: cluster-1
                  namespace: ns-1
                  user: user-1
                name: cluster-1
              - context:
                  cluster: cluster-2
                  namespace: ns-2
                  user: user-2
                name: cluster-2
              - context:
                  cluster: cluster-3
                  user: user-3
                name: cluster-3
            current-context: cluster-2
            kind: Config
            preferences: {}
            users: []
            "#
    };

    mod context {
        use super::*;

        mod context指定あり {
            use super::*;
            use pretty_assertions::assert_eq;

            #[test]
            fn configに存在するときokを返す() {
                let kubeconfig = Kubeconfig::from_yaml(CONFIG).unwrap();

                let context =
                    Context::try_from(&kubeconfig, Some("cluster-1".to_string())).unwrap();

                assert_eq!(context.as_str(), "cluster-1");
            }

            #[test]
            fn configに存在しないときerrを返す() {
                let kubeconfig = Kubeconfig::from_yaml(CONFIG).unwrap();

                let context = Context::try_from(&kubeconfig, Some("nothing".to_string()));

                assert_eq!(context.is_err(), true);
            }
        }

        mod context指定なし {
            use super::*;
            use pretty_assertions::assert_eq;

            #[test]
            fn current_contextがあるときcurrent_contextを返す() {
                let kubeconfig = Kubeconfig::from_yaml(CONFIG).unwrap();

                let context = Context::try_from(&kubeconfig, None).unwrap();

                assert_eq!(context.as_str(), "cluster-2");
            }

            #[test]
            fn current_contextがないとき1つ目のcontextを返す() {
                let config = indoc! {
                    r#"
                        apiVersion: v1
                        clusters: []
                        contexts:
                          - context:
                              cluster: cluster-1
                              namespace: ns-1
                              user: user-1
                            name: cluster-1
                          - context:
                              cluster: cluster-2
                              namespace: ns-2
                              user: user-2
                            name: cluster-2
                          - context:
                              cluster: cluster-3
                              user: user-3
                            name: cluster-3
                        kind: Config
                        preferences: {}
                        users: []
                        "#
                };

                let kubeconfig = Kubeconfig::from_yaml(config).unwrap();

                let context = Context::try_from(&kubeconfig, None).unwrap();

                assert_eq!(context.as_str(), "cluster-1");
            }

            #[test]
            fn current_contextとcontextsがないときerrを返す() {
                let config = indoc! {
                    r#"
                        apiVersion: v1
                        clusters: []
                        contexts: []
                        kind: Config
                        preferences: {}
                        users: []
                        "#
                };

                let kubeconfig = Kubeconfig::from_yaml(config).unwrap();

                let context = Context::try_from(&kubeconfig, None);

                assert_eq!(context.is_err(), true);
            }
        }
    }

    mod context_switch_action_error_tests {
        use super::*;

        /// Runs a subprocess that fails like a broken exec plugin, producing a
        /// real `std::process::Output` with the given stdout/stderr contents.
        /// (`std::process::Output` has no public constructor, so spawning a
        /// subprocess is the only way to build one.)
        fn failing_exec_output(stdout: &str, stderr: &str) -> std::process::Output {
            #[cfg(unix)]
            {
                let mut script = String::new();
                if !stdout.is_empty() {
                    script.push_str(&format!("printf '%s\\n' '{stdout}'; "));
                }
                if !stderr.is_empty() {
                    script.push_str(&format!("printf '%s\\n' '{stderr}' >&2; "));
                }
                script.push_str("exit 1");

                std::process::Command::new("sh")
                    .args(["-c", &script])
                    .output()
                    .unwrap()
            }

            #[cfg(windows)]
            {
                let mut script = String::new();
                if !stdout.is_empty() {
                    script.push_str(&format!("echo {stdout} & "));
                }
                if !stderr.is_empty() {
                    script.push_str(&format!("echo {stderr} 1>&2 & "));
                }
                script.push_str("exit 1");

                std::process::Command::new("cmd")
                    .args(["/C", &script])
                    .output()
                    .unwrap()
            }
        }

        fn auth_exec_error(stdout: &str, stderr: &str) -> anyhow::Error {
            let out = failing_exec_output(stdout, stderr);

            let auth_error = kube::client::AuthError::AuthExecRun {
                cmd: r#"KUBERNETES_EXEC_INFO="{\"kind\":\"ExecCredential\"}" sh -c ..."#
                    .to_string(),
                status: out.status,
                out,
            };

            anyhow::Error::from(kube::Error::Auth(auth_error))
        }

        #[test]
        fn execエラーのときプラグインのstderrだけを含む() {
            let err = auth_exec_error("", "ERROR: credentials expired, please login again");

            let actual = context_switch_action_error("broken", "kind-dev", &err);

            assert_eq!(actual.source, ErrorSource::Context);
            assert_eq!(
                actual.summary,
                "Failed to switch to context \"broken\". Still using \"kind-dev\"."
            );
            assert_eq!(
                actual.details,
                "ERROR: credentials expired, please login again"
            );
        }

        #[test]
        fn preserves_multiline_and_indentation_of_exec_error() {
            let multiline = "ERROR: (gcloud.config.config-helper) You do not currently have an active account selected.\nPlease run:\n\n  $ gcloud auth login";
            let err = auth_exec_error("", multiline);

            let actual = context_switch_action_error("gke_xxx", "kind-dev", &err);

            assert_eq!(
                actual.summary,
                "Failed to switch to context \"gke_xxx\". Still using \"kind-dev\"."
            );
            assert_eq!(actual.details, multiline);
        }

        #[test]
        fn execエラーのときコマンド文字列やデバッグ出力を含まない() {
            let err = auth_exec_error("", "some error");

            let actual = context_switch_action_error("broken", "kind-dev", &err);

            assert!(!actual.summary.contains("KUBERNETES_EXEC_INFO"));
            assert!(!actual.details.contains("KUBERNETES_EXEC_INFO"));
            assert!(!actual.details.contains("ExitStatus"));
            assert!(!actual.details.contains("stdout"));
        }

        #[test]
        fn execエラー以外のときエラーチェーンにフォールバックする() {
            let err = anyhow::anyhow!("certificate verify failed");

            let actual = context_switch_action_error("broken", "kind-dev", &err);

            assert_eq!(
                actual.summary,
                "Failed to switch to context \"broken\". Still using \"kind-dev\"."
            );
            assert_eq!(actual.details, "certificate verify failed");
        }

        #[test]
        fn stderrが空のときプラグインのstdoutにフォールバックする() {
            let err = auth_exec_error("plugin wrote to stdout", "");

            let actual = context_switch_action_error("broken", "kind-dev", &err);

            assert_eq!(
                actual.summary,
                "Failed to switch to context \"broken\". Still using \"kind-dev\"."
            );
            assert_eq!(actual.details, "plugin wrote to stdout");
        }

        #[test]
        fn stdoutもstderrも空のとき終了ステータスにフォールバックする() {
            let err = auth_exec_error("", "");

            let actual = context_switch_action_error("broken", "kind-dev", &err);

            assert_eq!(
                actual.summary,
                "Failed to switch to context \"broken\". Still using \"kind-dev\"."
            );
            assert!(
                actual
                    .details
                    .starts_with("auth exec command failed with exit"),
                "unexpected details: {}",
                actual.details
            );
            assert!(!actual.details.contains("KUBERNETES_EXEC_INFO"));
        }

        #[test]
        fn builds_action_error_for_yaml_resource_fetch_failure() {
            let core_res = ApiResource::Api {
                name: "pods".to_string(),
                version: "v1".to_string(),
                scope: kube::discovery::Scope::Namespaced,
            };
            let err = anyhow::anyhow!("forbidden");
            let actual = yaml_resource_list_action_error(&core_res, &err);
            assert_eq!(actual.source, ErrorSource::Yaml);
            assert_eq!(actual.summary, "Failed to fetch resources for \"pods\".");
            assert_eq!(actual.details, "forbidden");

            let apis_res = ApiResource::Apis {
                name: "deployments".to_string(),
                group: "apps".to_string(),
                version: "v1".to_string(),
                preferred_version: true,
                scope: kube::discovery::Scope::Namespaced,
            };
            let exec_err = auth_exec_error("", "ERROR: token expired");
            let actual = yaml_resource_list_action_error(&apis_res, &exec_err);
            assert_eq!(actual.source, ErrorSource::Yaml);
            assert_eq!(
                actual.summary,
                "Failed to fetch resources for \"deployments.apps (*v1)\"."
            );
            assert_eq!(actual.details, "ERROR: token expired");
        }
    }

    /// Ctrl+Space でキャッシュ済みのコンテキストに切り替えたときの経路。
    /// クライアントの作成には成功し、その後のリクエストでトークンの更新に失敗する。
    #[cfg(unix)]
    mod token_refresh_failure {
        use kube::config::{
            AuthInfo,
            Cluster,
            Context as KubeContext,
            ExecConfig,
            NamedAuthInfo,
            NamedCluster,
            NamedContext,
        };

        use super::*;

        /// 1回目の呼び出しでは期限切れのトークンを返し、2回目（トークンの更新）では失敗する
        /// exec プラグインを使う kubeconfig を作る。
        fn kubeconfig_with_expiring_exec_plugin(marker: &std::path::Path) -> Kubeconfig {
            let marker = marker.display();
            let script = format!(
                r#"if [ -e '{marker}' ]; then echo 'ERROR: credentials expired' >&2; exit 1; fi
touch '{marker}'
echo '{{"apiVersion":"client.authentication.k8s.io/v1beta1","kind":"ExecCredential","status":{{"token":"dummy","expirationTimestamp":"2000-01-01T00:00:00Z"}}}}'"#
            );

            Kubeconfig {
                clusters: vec![NamedCluster {
                    name: "cluster".into(),
                    cluster: Some(Cluster {
                        server: Some("https://127.0.0.1:1".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                auth_infos: vec![NamedAuthInfo {
                    name: "user".into(),
                    auth_info: Some(AuthInfo {
                        exec: Some(ExecConfig {
                            api_version: Some("client.authentication.k8s.io/v1beta1".into()),
                            command: Some("sh".into()),
                            args: Some(vec!["-c".into(), script]),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                contexts: vec![NamedContext {
                    name: "expired".into(),
                    context: Some(KubeContext {
                        cluster: "cluster".into(),
                        user: Some("user".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                current_context: Some("expired".into()),
                ..Default::default()
            }
        }

        #[tokio::test]
        async fn トークンの更新に失敗したときもプラグインのstderrだけを含む() {
            let dir = std::env::temp_dir().join(format!(
                "kubetui-token-refresh-failure-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let marker = dir.join("issued");
            let _ = std::fs::remove_file(&marker);

            let kubeconfig = kubeconfig_with_expiring_exec_plugin(&marker);

            let store = KubeStore::try_from_kubeconfig_with_context(kubeconfig, "expired")
                .await
                .unwrap();
            let client = store.get("expired").unwrap().client.clone();

            let err = fetch_all_namespaces(client).await.unwrap_err();

            let _ = std::fs::remove_dir_all(&dir);

            assert_eq!(trimmed_error_message(&err), "ERROR: credentials expired");
        }
    }
}
