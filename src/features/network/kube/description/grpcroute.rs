mod v1alpha2;

use anyhow::{Context as _, Result};
use kube::{Api, Client};

use crate::{
    features::{
        api_resources::kube::SharedApiResources,
        network::message::NetworkRequestTargetParams,
    },
    kube::{apis::networking::gateway, KubeClientRequest},
};

use super::{Fetch, FetchedData};

pub(super) struct GRPCRouteDescriptionWorker<'a, C>
where
    C: KubeClientRequest,
{
    client: &'a C,
    namespace: String,
    name: String,
    version: String,
}

#[async_trait::async_trait]
impl<'a, C> Fetch<'a, C> for GRPCRouteDescriptionWorker<'a, C>
where
    C: KubeClientRequest,
{
    fn new(client: &'a C, params: NetworkRequestTargetParams, _: SharedApiResources) -> Self {
        let NetworkRequestTargetParams {
            namespace,
            name,
            version,
        } = params;

        Self {
            client,
            namespace,
            name,
            version,
        }
    }

    async fn fetch(&self) -> Result<FetchedData> {
        match self.version.as_str() {
            "v1alpha2" => {
                fetch_v1alpha2(self.client.client().clone(), &self.name, &self.namespace).await
            }

            _ => {
                unreachable!()
            }
        }
    }
}

async fn fetch_v1alpha2(client: Client, name: &str, namespace: &str) -> Result<FetchedData> {
    let api = Api::<gateway::v1alpha2::GRPCRoute>::namespaced(client.clone(), namespace);

    let route = api.get(name).await.context(format!(
        "Failed to fetch GRPCRoute: namespace={}, name={}",
        namespace, name
    ))?;

    let description = v1alpha2::Description::new(route.clone());

    let related_resources = v1alpha2::discover_related_resources(client, namespace, &route).await?;

    let mut yaml = serde_yaml::to_string(&description)?
        .lines()
        .map(ToString::to_string)
        .collect::<Vec<String>>();

    let mut related_resources_yaml = serde_yaml::to_string(&related_resources)?
        .lines()
        .map(ToString::to_string)
        .collect::<Vec<String>>();

    if !related_resources_yaml.is_empty() {
        yaml.push("".into());

        yaml.append(&mut related_resources_yaml);
    }

    Ok(yaml)
}
