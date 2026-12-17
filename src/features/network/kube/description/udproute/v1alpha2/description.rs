use k8s_openapi::apimachinery::pkg::apis::meta::v1::Condition;
use kube::ResourceExt;
use serde::{Deserialize, Serialize};

use crate::kube::apis::networking::gateway::v1alpha2::{
    UDPRoute,
    UDPRouteSpec,
    UDPRouteStatus,
    UDPRouteStatusParents,
    UDPRouteStatusParentsParentRef,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Description {
    udproute: DescriptionUDPRoute,
}

impl Description {
    pub fn new(route: UDPRoute) -> Self {
        Self {
            udproute: DescriptionUDPRoute::new(route),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MetadataName {
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DescriptionUDPRoute {
    metadata: MetadataName,

    spec: UDPRouteSpec,

    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<UDPRouteStatusWrapper>,
}

impl DescriptionUDPRoute {
    fn new(route: UDPRoute) -> Self {
        let name = route.name_any();

        let UDPRoute {
            metadata: _,
            spec,
            status,
        } = route;

        let status_wrapper = status.map(UDPRouteStatusWrapper::new);

        Self {
            metadata: MetadataName { name },
            spec,
            status: status_wrapper,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UDPRouteStatusWrapper {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parents: Vec<RouteParentStatusWrapper>,
}

impl UDPRouteStatusWrapper {
    fn new(status: UDPRouteStatus) -> Self {
        let parents = status
            .parents
            .into_iter()
            .map(RouteParentStatusWrapper::new)
            .collect();

        Self { parents }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RouteParentStatusWrapper {
    #[serde(flatten)]
    #[serde(with = "UDPRouteStatusParentsDef")]
    status: UDPRouteStatusParents,
}

impl RouteParentStatusWrapper {
    fn new(status: UDPRouteStatusParents) -> Self {
        Self { status }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "UDPRouteStatusParents")]
#[serde(rename_all = "camelCase")]
struct UDPRouteStatusParentsDef {
    #[serde(skip)]
    conditions: Option<Vec<Condition>>,

    controller_name: String,

    parent_ref: UDPRouteStatusParentsParentRef,
}
