//! Gateway API のルート系リソース (TLSRoute, TCPRoute, UDPRoute, GRPCRoute) に
//! 共通する関連リソースの探索ロジック。
//!
//! 各ルート型の parentRefs / backendRefs はフィールド構成が同じだが別型のため、
//! いったん [`RefInfo`] に抽出してから共通の探索処理に渡す。

use anyhow::Result;
use futures::StreamExt as _;
use k8s_openapi::{
    api::core::v1::{Pod, Service},
    Resource as _,
};
use kube::{api::ListParams, Api, Client, ResourceExt as _};
use serde::{Deserialize, Serialize};

use crate::{
    features::network::kube::description::utils::ExtractNamespace as _,
    kube::apis::networking::gateway::v1::Gateway,
    logger,
};

/// ルート型の parentRefs / backendRefs から抽出した参照情報。
pub struct RefInfo {
    pub group: Option<String>,
    pub kind: Option<String>,
    pub name: String,
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteRelatedResources {
    pub related_resources: RouteRelatedResourceItems,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteRelatedResourceItems {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateways: Option<RelatedGateways>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub services: Option<RelatedServices>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pods: Option<RelatedPods>,
}

pub type RelatedGateways = Vec<RelatedGateway>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RelatedGateway {
    /// Gateway Name
    pub name: String,

    /// Gateway Namespace
    pub namespace: String,
}

pub type RelatedServices = Vec<RelatedService>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelatedService {
    /// Service Name
    pub name: String,

    /// Service Namespace
    pub namespace: String,

    #[serde(skip)]
    pub resource: Service,
}

impl Eq for RelatedService {}

impl Ord for RelatedService {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.name
            .cmp(&other.name)
            .then_with(|| self.namespace.cmp(&other.namespace))
    }
}

impl PartialEq for RelatedService {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.namespace == other.namespace
    }
}

impl PartialOrd for RelatedService {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub type RelatedPods = Vec<RelatedPod>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RelatedPod {
    /// Pod Name
    pub name: String,

    /// Pod Namespace
    pub namespace: String,

    /// Service Name
    pub service: String,
}

/// parentRefs から Gateway への参照を抽出する。
/// Gateway 以外への参照はスキップする。
pub fn discover_gateways(
    route_namespace: &str,
    parent_refs: &[RefInfo],
) -> Option<RelatedGateways> {
    if parent_refs.is_empty() {
        return None;
    }

    let mut result: Vec<_> = parent_refs
        .iter()
        .flat_map(|parent_ref| {
            let group = parent_ref
                .group
                .clone()
                .unwrap_or_else(|| Gateway::GROUP.to_string());

            let kind = parent_ref
                .kind
                .clone()
                .unwrap_or_else(|| Gateway::KIND.to_string());

            if group != Gateway::GROUP || kind != Gateway::KIND {
                logger!(
                    warn,
                    "ParentRef is not a Gateway, skipping. Group: {group}, Kind: {kind} namespace: {namespace} name: {name}",
                    namespace = parent_ref.namespace.as_deref().unwrap_or(route_namespace),
                    name = parent_ref.name,
                );

                return None;
            }

            Some(RelatedGateway {
                name: parent_ref.name.clone(),
                namespace: parent_ref
                    .namespace
                    .clone()
                    .unwrap_or_else(|| route_namespace.to_string()),
            })
        })
        .collect();

    result.sort();
    result.dedup();

    if result.is_empty() {
        None
    } else {
        Some(result)
    }
}

/// backendRefs が参照する Service を取得する。
/// core グループの Service 以外への参照はスキップする。
pub async fn discover_services(
    client: Client,
    route_namespace: &str,
    backend_refs: Vec<RefInfo>,
) -> Result<Option<RelatedServices>> {
    // Identical backend refs are common (e.g. several GRPCRoute rules pointing
    // at the same service); fetch each distinct reference only once.
    let mut seen = std::collections::BTreeSet::new();
    let fetch_service_args: Vec<_> = backend_refs
        .into_iter()
        .filter(|r| {
            let namespace = r
                .namespace
                .clone()
                .unwrap_or_else(|| route_namespace.to_string());

            seen.insert((namespace, r.name.clone(), r.group.clone(), r.kind.clone()))
        })
        .map(move |r| (route_namespace.to_string(), r))
        .collect();

    let task = tokio::spawn(async move {
        let futures = fetch_service_args.into_iter().map(|args| {
            let client = client.clone();
            async move { fetch_service(client, args.0, args.1).await }
        });

        let stream = futures::stream::iter(futures).buffer_unordered(20);

        let result: Vec<Option<RelatedService>> = stream.collect().await;

        result.into_iter().flatten().collect::<Vec<_>>()
    });

    let mut result = task.await?;

    result.sort();
    result.dedup();

    if result.is_empty() {
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

async fn fetch_service(
    client: Client,
    route_namespace: String,
    r: RefInfo,
) -> Option<RelatedService> {
    if r.group.as_ref().is_some_and(|g| !g.is_empty())
        || r.kind.as_ref().is_some_and(|k| k != Service::KIND)
    {
        return None;
    }

    let namespace = r.namespace.as_ref().unwrap_or(&route_namespace);

    let api = Api::<Service>::namespaced(client, namespace);

    match api.get(&r.name).await {
        Ok(service) => {
            Some(RelatedService {
                name: service.name_any(),
                namespace: service.extract_namespace(),
                resource: service,
            })
        }

        Err(err) => {
            logger!(
                error,
                "failed to get service {namespace}/{name}: {err}",
                name = r.name
            );

            None
        }
    }
}

/// Service のセレクターにマッチする Pod を取得する。
pub async fn discover_pods(
    client: Client,
    services: &[RelatedService],
) -> Result<Option<RelatedPods>> {
    let services = services.to_vec();

    let task = tokio::spawn(async move {
        let futures = futures::stream::iter(services.into_iter().map(|svc| {
            let client = client.clone();
            let svc_name = svc.name.clone();
            let svc_namespace = svc.namespace.clone();
            let svc = svc.resource.clone();

            async move { fetch_pods(client, svc_name, svc_namespace, svc).await }
        }))
        .buffer_unordered(20);

        let result: Vec<Option<Vec<RelatedPod>>> = futures.collect::<Vec<_>>().await;

        result.into_iter().flatten().flatten().collect::<Vec<_>>()
    });

    let mut result = task.await?;

    result.sort();
    result.dedup();

    if result.is_empty() {
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

async fn fetch_pods(
    client: Client,
    svc_name: String,
    svc_namespace: String,
    svc: Service,
) -> Option<Vec<RelatedPod>> {
    let spec = svc.spec.as_ref()?;

    let selector = spec.selector.as_ref()?;

    // An empty selector map serializes to an empty labelSelector, which the
    // API server matches against every pod in the namespace.
    if selector.is_empty() {
        return None;
    }

    let label_selector = selector_to_query(selector);

    let lp = ListParams::default().labels(&label_selector);

    let api = Api::<Pod>::namespaced(client.clone(), &svc_namespace);

    match api.list(&lp).await {
        Ok(pods) => {
            Some(
                pods.into_iter()
                    .map(|pod| {
                        RelatedPod {
                            name: pod.name_any(),
                            namespace: pod.extract_namespace(),
                            service: svc_name.clone(),
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        }
        Err(_) => None,
    }
}

fn selector_to_query(selector: &std::collections::BTreeMap<String, String>) -> String {
    selector
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<String>>()
        .join(",")
}

/// parentRefs / backendRefs から関連リソース (Gateway, Service, Pod) を探索する。
pub async fn discover_related_resources(
    client: Client,
    route_namespace: &str,
    parent_refs: &[RefInfo],
    backend_refs: Vec<RefInfo>,
) -> Result<RouteRelatedResources> {
    let gateways = discover_gateways(route_namespace, parent_refs);

    let services = discover_services(client.clone(), route_namespace, backend_refs).await?;

    let pods = if let Some(services) = services.as_ref() {
        discover_pods(client.clone(), services).await?
    } else {
        None
    };

    Ok(RouteRelatedResources {
        related_resources: RouteRelatedResourceItems {
            gateways,
            services,
            pods,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parent_ref(name: &str) -> RefInfo {
        RefInfo {
            group: None,
            kind: None,
            name: name.into(),
            namespace: None,
        }
    }

    mod discover_gateways {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn デフォルトのnamespaceはルートのnamespaceになる() {
            let refs = vec![parent_ref("gw-1")];

            let actual = discover_gateways("default", &refs).unwrap();

            assert_eq!(
                actual,
                vec![RelatedGateway {
                    name: "gw-1".into(),
                    namespace: "default".into(),
                }]
            );
        }

        #[test]
        fn 重複する参照はひとつにまとめる() {
            // sectionName 違いで同じ Gateway を指す複数の parentRefs
            let refs = vec![parent_ref("gw-1"), parent_ref("gw-1"), parent_ref("gw-2")];

            let actual = discover_gateways("default", &refs).unwrap();

            assert_eq!(
                actual,
                vec![
                    RelatedGateway {
                        name: "gw-1".into(),
                        namespace: "default".into(),
                    },
                    RelatedGateway {
                        name: "gw-2".into(),
                        namespace: "default".into(),
                    },
                ]
            );
        }

        #[test]
        fn gateway以外の参照はスキップする() {
            let refs = vec![
                RefInfo {
                    group: Some("servicemesh.example.com".into()),
                    kind: Some("Mesh".into()),
                    name: "mesh".into(),
                    namespace: None,
                },
                parent_ref("gw-1"),
            ];

            let actual = discover_gateways("default", &refs).unwrap();

            assert_eq!(
                actual,
                vec![RelatedGateway {
                    name: "gw-1".into(),
                    namespace: "default".into(),
                }]
            );
        }

        #[test]
        fn 空の参照ではnoneを返す() {
            assert!(discover_gateways("default", &[]).is_none());
        }
    }

    mod selector_to_query {
        use super::*;
        use pretty_assertions::assert_eq;

        #[test]
        fn ラベルをカンマ区切りのクエリに変換する() {
            let selector = std::collections::BTreeMap::from([
                ("app".to_string(), "web".to_string()),
                ("version".to_string(), "v1".to_string()),
            ]);

            assert_eq!(selector_to_query(&selector), "app=web,version=v1");
        }
    }
}
