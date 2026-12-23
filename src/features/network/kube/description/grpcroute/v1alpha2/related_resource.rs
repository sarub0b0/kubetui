use anyhow::Result;
use kube::Client;

use crate::{
    features::network::kube::description::route_common::{
        discover_related_resources as discover,
        RefInfo,
        RouteRelatedResources,
    },
    kube::apis::networking::gateway::v1alpha2::GRPCRoute,
};

pub async fn discover_related_resources(
    client: Client,
    route_namespace: &str,
    route: &GRPCRoute,
) -> Result<RouteRelatedResources> {
    let parent_refs = extract_parent_refs(route);

    let backend_refs = extract_backend_refs(route);

    discover(client, route_namespace, &parent_refs, backend_refs).await
}

fn extract_parent_refs(route: &GRPCRoute) -> Vec<RefInfo> {
    route
        .spec
        .parent_refs
        .as_ref()
        .map(|parent_refs| {
            parent_refs
                .iter()
                .map(|r| {
                    RefInfo {
                        group: r.group.clone(),
                        kind: r.kind.clone(),
                        name: r.name.clone(),
                        namespace: r.namespace.clone(),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn extract_backend_refs(route: &GRPCRoute) -> Vec<RefInfo> {
    route
        .spec
        .rules
        .as_ref()
        .map(|rules| {
            rules
                .iter()
                .filter_map(|rule| rule.backend_refs.as_ref())
                .flat_map(|backend_refs| {
                    backend_refs.iter().map(|r| {
                        RefInfo {
                            group: r.group.clone(),
                            kind: r.kind.clone(),
                            name: r.name.clone(),
                            namespace: r.namespace.clone(),
                        }
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}
