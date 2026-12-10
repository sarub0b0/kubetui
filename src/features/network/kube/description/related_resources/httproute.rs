use k8s_openapi::{List, Resource as _};
use kube::Resource as _;

use crate::{
    features::api_resources::kube::SharedApiResources,
    kube::apis::networking::gateway::v1::{Gateway, HTTPRoute},
};

use super::Filter;

/// Whether the cluster serves `httproutes` at v1. The reverse chain is
/// only fetched when served so that clusters without the Gateway API
/// CRDs are unaffected.
pub async fn httproute_v1_served(api_resources: &SharedApiResources) -> bool {
    api_resources.read().await.iter().any(|api| {
        api.group() == HTTPRoute::GROUP
            && api.name() == HTTPRoute::URL_PATH_SEGMENT
            && api.version() == "v1"
    })
}

/// True when a backend ref points at a core Service in the route's own
/// namespace (explicitly or by defaulting).
fn references_service(
    route_namespace: Option<&str>,
    group: Option<&String>,
    kind: Option<&String>,
    namespace: Option<&String>,
) -> bool {
    if group.is_some_and(|g| !g.is_empty()) {
        return false;
    }

    if kind.is_some_and(|k| k != "Service") {
        return false;
    }

    match (namespace, route_namespace) {
        (None, _) => true,
        (Some(backend_ns), Some(route_ns)) => backend_ns == route_ns,
        // The route has no namespace in its metadata (should not happen for
        // namespaced resources); only namespaced refs can match.
        (Some(_), None) => false,
    }
}

impl Filter<Vec<String>> for List<HTTPRoute> {
    type Filtered = HTTPRoute;

    fn filter_by_item(&self, arg: &Vec<String>) -> Option<List<Self::Filtered>> {
        let ret: Vec<HTTPRoute> = self
            .items
            .iter()
            .filter(|route| {
                let route_namespace = route.meta().namespace.as_deref();

                route.spec.rules.as_ref().is_some_and(|rules| {
                    rules.iter().any(|rule| {
                        rule.backend_refs.as_ref().is_some_and(|backend_refs| {
                            backend_refs.iter().any(|backend| {
                                arg.iter().any(|name| name == &backend.name)
                                    && references_service(
                                        route_namespace,
                                        backend.group.as_ref(),
                                        backend.kind.as_ref(),
                                        backend.namespace.as_ref(),
                                    )
                            })
                        })
                    })
                })
            })
            .cloned()
            .collect();

        if !ret.is_empty() {
            Some(List {
                items: ret,
                ..Default::default()
            })
        } else {
            None
        }
    }
}

/// True when a parent ref points at a Gateway in the route's own namespace
/// (explicitly or by defaulting).
///
/// Only an absent group defaults to `gateway.networking.k8s.io`; an explicit
/// empty group is the Kubernetes core group and never refers to a Gateway.
fn references_gateway(
    route_namespace: Option<&str>,
    group: Option<&String>,
    kind: Option<&String>,
    namespace: Option<&String>,
) -> bool {
    if group.is_some_and(|g| g != Gateway::GROUP) {
        return false;
    }

    if kind.is_some_and(|k| k != Gateway::KIND) {
        return false;
    }

    match (namespace, route_namespace) {
        (None, _) => true,
        (Some(parent_ns), Some(route_ns)) => parent_ns == route_ns,
        (Some(_), None) => false,
    }
}

/// Names of the Gateways referenced by the routes' `parentRefs`, restricted
/// to same-namespace references (deduplicated).
pub fn gateway_names(routes: &List<HTTPRoute>) -> Vec<String> {
    let mut names: Vec<String> = routes
        .items
        .iter()
        .flat_map(|route| {
            let route_namespace = route.meta().namespace.as_deref();

            route
                .spec
                .parent_refs
                .as_ref()
                .map(|parent_refs| {
                    parent_refs
                        .iter()
                        .filter(|parent| {
                            references_gateway(
                                route_namespace,
                                parent.group.as_ref(),
                                parent.kind.as_ref(),
                                parent.namespace.as_ref(),
                            )
                        })
                        .map(|parent| parent.name.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .collect();

    names.sort();
    names.dedup();
    names
}

impl Filter<Vec<String>> for List<Gateway> {
    type Filtered = Gateway;

    fn filter_by_item(&self, arg: &Vec<String>) -> Option<List<Self::Filtered>> {
        let ret: Vec<Gateway> = self
            .items
            .iter()
            .filter(|gateway| {
                gateway
                    .meta()
                    .name
                    .as_ref()
                    .is_some_and(|name| arg.iter().any(|arg_name| arg_name == name))
            })
            .cloned()
            .collect();

        if !ret.is_empty() {
            Some(List {
                items: ret,
                ..Default::default()
            })
        } else {
            None
        }
    }
}

#[allow(clippy::bool_assert_comparison)]
#[cfg(test)]
mod tests {
    use super::*;

    mod filter {
        use super::*;

        use indoc::indoc;

        fn httproutes() -> List<HTTPRoute> {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      rules:
                        - backendRefs:
                            - name: service-1
                  - metadata:
                      name: route-2
                      namespace: default
                    spec:
                      rules:
                        - backendRefs:
                            - name: service-2
                  - metadata:
                      name: route-3
                      namespace: default
                    spec:
                      rules:
                        - backendRefs:
                            - name: service-1
                            - name: service-3
                        - backendRefs:
                            - name: service-2
                "
            };

            serde_yaml::from_str(yaml).unwrap()
        }

        fn route_names(list: &Option<List<HTTPRoute>>) -> Vec<String> {
            list.as_ref()
                .map(|l| {
                    l.items
                        .iter()
                        .filter_map(|r| r.meta().name.clone())
                        .collect()
                })
                .unwrap_or_default()
        }

        #[test]
        fn backend_refsに指定されたservice名を含むときそのrouteのリストを返す() {
            let services = vec!["service-1".into(), "service-2".into()];

            let actual = httproutes().filter_by_item(&services);

            assert_eq!(route_names(&actual), vec!["route-1", "route-2", "route-3"]);
        }

        #[test]
        fn backend_refsに指定されたservice名を含まないときnoneを返す() {
            let services = vec!["hoge".into(), "fuga".into()];

            let actual = httproutes().filter_by_item(&services);

            assert_eq!(actual.is_none(), true);
        }

        #[test]
        fn service名の一部だけ一致するときそのrouteのみ返す() {
            let services = vec!["service-1".into()];

            let actual = httproutes().filter_by_item(&services);

            assert_eq!(route_names(&actual), vec!["route-1", "route-3"]);
        }

        #[test]
        fn 非coreのgroupのbackend_refはマッチしない() {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      rules:
                        - backendRefs:
                            - name: service-1
                              group: example.com
                "
            };
            let routes: List<HTTPRoute> = serde_yaml::from_str(yaml).unwrap();

            let actual = routes.filter_by_item(&vec!["service-1".into()]);

            assert_eq!(actual.is_none(), true);
        }

        #[test]
        fn service以外のkindのbackend_refはマッチしない() {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      rules:
                        - backendRefs:
                            - name: service-1
                              kind: ServiceImport
                "
            };
            let routes: List<HTTPRoute> = serde_yaml::from_str(yaml).unwrap();

            let actual = routes.filter_by_item(&vec!["service-1".into()]);

            assert_eq!(actual.is_none(), true);
        }

        #[test]
        fn 別namespaceを指すbackend_refはマッチしない() {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      rules:
                        - backendRefs:
                            - name: service-1
                              namespace: other
                "
            };
            let routes: List<HTTPRoute> = serde_yaml::from_str(yaml).unwrap();

            let actual = routes.filter_by_item(&vec!["service-1".into()]);

            assert_eq!(actual.is_none(), true);
        }

        #[test]
        fn 同一namespaceを明示するbackend_refはマッチする() {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      rules:
                        - backendRefs:
                            - name: service-1
                              namespace: default
                "
            };
            let routes: List<HTTPRoute> = serde_yaml::from_str(yaml).unwrap();

            let actual = routes.filter_by_item(&vec!["service-1".into()]);

            assert_eq!(route_names(&actual), vec!["route-1"]);
        }
    }

    mod gateway_names {
        use super::*;

        use indoc::indoc;

        #[test]
        fn parent_refsからgateway名を抽出する() {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      parentRefs:
                        - name: gw-1
                        - name: gw-2
                  - metadata:
                      name: route-2
                      namespace: default
                    spec:
                      parentRefs:
                        - name: gw-2
                "
            };
            let routes: List<HTTPRoute> = serde_yaml::from_str(yaml).unwrap();

            let actual = gateway_names(&routes);

            assert_eq!(actual, vec!["gw-1", "gw-2"]);
        }

        #[test]
        fn gateway以外のkindのparent_refは除外する() {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      parentRefs:
                        - name: gw-1
                        - name: mesh
                          kind: Mesh
                          group: servicemesh.example.com
                "
            };
            let routes: List<HTTPRoute> = serde_yaml::from_str(yaml).unwrap();

            let actual = gateway_names(&routes);

            assert_eq!(actual, vec!["gw-1"]);
        }

        #[test]
        fn 空のgroupを明示するparent_refは除外する() {
            // GAMMA mesh など core group ("") を明示する参照は
            // Gateway ではないので対象にしない。
            // mesh-service は kind を省略しているため kind の既定値
            // (Gateway) に倒れてしまう参照であり、group のチェックだけで
            // 除外できることを確認する。
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      parentRefs:
                        - name: mesh-service
                          group: ''
                        - name: gamma-mesh
                          group: ''
                          kind: Service
                        - name: gw-1
                "
            };
            let routes: List<HTTPRoute> = serde_yaml::from_str(yaml).unwrap();

            let actual = gateway_names(&routes);

            assert_eq!(actual, vec!["gw-1"]);
        }

        #[test]
        fn 別namespaceを指すparent_refは除外する() {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: route-1
                      namespace: default
                    spec:
                      parentRefs:
                        - name: gw-1
                          namespace: other
                        - name: gw-2
                          namespace: default
                "
            };
            let routes: List<HTTPRoute> = serde_yaml::from_str(yaml).unwrap();

            let actual = gateway_names(&routes);

            assert_eq!(actual, vec!["gw-2"]);
        }
    }

    mod gateway_filter {
        use super::*;

        use indoc::indoc;

        fn gateways() -> List<Gateway> {
            let yaml = indoc! {
                "
                items:
                  - metadata:
                      name: gw-1
                      namespace: default
                    spec:
                      gatewayClassName: test
                      listeners: []
                  - metadata:
                      name: gw-2
                      namespace: default
                    spec:
                      gatewayClassName: test
                      listeners: []
                "
            };

            serde_yaml::from_str(yaml).unwrap()
        }

        #[test]
        fn 指定された名前のgatewayのみ返す() {
            let actual = gateways().filter_by_item(&vec!["gw-1".into()]);

            let names: Vec<String> = actual
                .unwrap()
                .items
                .iter()
                .filter_map(|g| g.meta().name.clone())
                .collect();

            assert_eq!(names, vec!["gw-1"]);
        }

        #[test]
        fn 一致しないときnoneを返す() {
            let actual = gateways().filter_by_item(&vec!["nosuch".into()]);

            assert_eq!(actual.is_none(), true);
        }
    }
}
