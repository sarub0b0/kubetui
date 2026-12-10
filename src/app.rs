use std::{collections::HashMap, str::FromStr as _, thread, time};

use anyhow::Result;
use crossbeam::channel::{bounded, Receiver, Sender};

use crate::{
    cmd::Command,
    config::{
        theme::{HighlightConfig, LabelColumnConfig},
        Config,
    },
    features::{
        api_resources::kube::ApiConfig,
        config::{
            ConfigColumn,
            ConfigColumnSpec,
            ConfigColumns,
            ConfigLabelColumn,
            DEFAULT_CONFIG_COLUMNS,
        },
        event::kube::EventConfig,
        network::{
            NetworkColumn,
            NetworkColumnSpec,
            NetworkColumns,
            NetworkLabelColumn,
            DEFAULT_NETWORK_COLUMNS,
        },
        node::{NodeColumn, NodeColumnSpec, NodeColumns, NodeLabelColumn},
        pod::{PodColumn, PodColumnSpec, PodColumns, PodLabelColumn},
    },
    kube::table::{HighlightRule, HighlightTarget},
    logger,
    message::Message,
    workers::{kube::YamlConfig, ApisConfig, KubeWorker, Render, Tick, UserInput},
};

pub struct App;

impl App {
    pub fn run(cmd: Command, config: Config) -> Result<()> {
        let split_direction = cmd.split_direction();
        let mut kube_worker_config = cmd.kube_worker_config();

        let (tx_input, rx_main): (Sender<Message>, Receiver<Message>) = bounded(128);
        let (tx_main, rx_kube): (Sender<Message>, Receiver<Message>) = bounded(256);
        let tx_kube = tx_input.clone();
        let tx_tick = tx_input.clone();

        let (tx_shutdown, rx_shutdown) = bounded::<Result<()>>(1);

        let user_input = UserInput::new(tx_input.clone(), tx_shutdown.clone());

        let pod_label_registry = build_pod_label_registry(&config.theme.pod.label_columns)?;
        let node_label_registry = build_node_label_registry(&config.theme.node.label_columns)?;
        let config_label_registry =
            build_config_label_registry(&config.theme.config.label_columns)?;
        let default_config_columns = build_default_config_columns(&config_label_registry);
        let network_label_registry =
            build_network_label_registry(&config.theme.network.label_columns)?;
        let default_network_columns = build_default_network_columns(&network_label_registry);

        kube_worker_config.pod_config.highlight_rules =
            build_pod_highlight_rules(&config.theme.pod.highlights, &pod_label_registry)?;

        kube_worker_config.node_config.highlight_rules =
            build_node_highlight_rules(&config.theme.node.highlights, &node_label_registry)?;

        kube_worker_config.pod_config.default_columns = build_pod_columns(
            cmd.pod_columns,
            cmd.pod_columns_preset,
            &config.theme.pod.default_preset,
            &config.theme.pod.column_presets,
            &pod_label_registry,
        )?;

        kube_worker_config.node_config.default_columns = build_node_columns(
            cmd.node_columns,
            cmd.node_columns_preset,
            &config.theme.node.default_preset,
            &config.theme.node.column_presets,
            &node_label_registry,
        )?;

        kube_worker_config.default_config_columns = default_config_columns.clone();
        kube_worker_config.default_network_columns = default_network_columns.clone();

        kube_worker_config.event_config = EventConfig::from(config.theme.clone());
        kube_worker_config.api_config = ApiConfig::from(config.theme.clone());
        kube_worker_config.apis_config = ApisConfig::from(config.theme.clone());
        kube_worker_config.yaml_config = YamlConfig::from(config.theme.clone());

        kube_worker_config.fallback_namespaces =
            config.fallback_namespaces.and_then(|namespaces| {
                let mut seen = std::collections::HashSet::new();
                let deduped: Vec<String> = namespaces
                    .into_iter()
                    .filter(|ns| seen.insert(ns.clone()))
                    .collect();
                if deduped.is_empty() {
                    None
                } else {
                    Some(deduped)
                }
            });

        let default_pod_columns = kube_worker_config.pod_config.default_columns.clone();
        let default_node_columns = kube_worker_config.node_config.default_columns.clone();

        let kube = KubeWorker::new(
            tx_kube.clone(),
            rx_kube.clone(),
            tx_shutdown.clone(),
            kube_worker_config,
        );

        let tick = Tick::new(
            tx_tick.clone(),
            time::Duration::from_millis(200),
            tx_shutdown.clone(),
        );

        let render = Render::new(
            tx_main.clone(),
            rx_main.clone(),
            tx_shutdown.clone(),
            split_direction,
            default_pod_columns,
            default_node_columns,
            default_config_columns,
            default_network_columns,
            pod_label_registry,
            node_label_registry,
            config_label_registry,
            network_label_registry,
            config.theme.clone(),
            cmd.clipboard,
            config.logging.max_lines,
        );

        logger!(info, "app start");

        thread::spawn(|| {
            kube.set_panic_hook();
            kube.start();
        });

        thread::spawn(move || {
            tick.set_panic_hook();
            tick.start();
        });

        thread::spawn(move || {
            user_input.set_panic_hook();
            user_input.start();
        });

        thread::spawn(move || {
            render.set_panic_hook();
            render.start();
        });

        let result = rx_shutdown.recv()?;

        logger!(info, "app end");

        result
    }
}

/// Compile one highlight config entry into a runtime rule.
///
/// `resolve_column` maps a generalized-form column name to its target; it is
/// only invoked for entries using the `column` + `match` form.
fn build_highlight_rule(
    hi: &HighlightConfig,
    resolve_column: &dyn Fn(&str) -> Result<HighlightTarget>,
) -> Result<HighlightRule> {
    let uses_legacy = hi.status.is_some();
    let uses_generalized = hi.column.is_some() || hi.match_.is_some();

    let (target, pattern) = match (uses_legacy, uses_generalized) {
        (true, false) => {
            (
                HighlightTarget::Column("Status".to_string()),
                hi.status.as_ref().expect("legacy form has status"),
            )
        }
        (false, true) => {
            let column = hi.column.as_ref().ok_or_else(|| {
                anyhow::anyhow!("highlight rule with 'match' is missing 'column'")
            })?;
            let pattern = hi.match_.as_ref().ok_or_else(|| {
                anyhow::anyhow!("highlight rule with 'column' is missing 'match'")
            })?;

            (resolve_column(column)?, pattern)
        }
        _ => {
            anyhow::bail!(
                "invalid highlight rule: use either 'status' or 'column' + 'match', not a mix"
            )
        }
    };

    let regex = regex::Regex::new(pattern)
        .map_err(|e| anyhow::anyhow!("invalid highlight regex '{}': {}", pattern, e))?;

    Ok(HighlightRule {
        target,
        regex,
        style: hi.style.into(),
    })
}

fn build_highlight_rules(
    kind: &str,
    highlights: &[HighlightConfig],
    resolve_column: impl Fn(&str) -> Result<HighlightTarget>,
) -> Result<Vec<HighlightRule>> {
    highlights
        .iter()
        .enumerate()
        .map(|(i, hi)| {
            build_highlight_rule(hi, &resolve_column)
                .map_err(|e| anyhow::anyhow!("{} highlight rule #{}: {}", kind, i + 1, e))
        })
        .collect()
}

/// Resolve a pod highlight column name to its target: a builtin column or a
/// label column from the registry (compared by normalized name, like column
/// presets).
fn resolve_pod_highlight_target(
    name: &str,
    registry: &[PodLabelColumn],
) -> Result<HighlightTarget> {
    if let Ok(builtin) = PodColumn::from_str(name) {
        return Ok(HighlightTarget::Column(builtin.as_str().to_string()));
    }

    let norm = PodColumn::normalize_column(name);
    if let Some(lc) = registry
        .iter()
        .find(|lc| PodColumn::normalize_column(&lc.name) == norm)
    {
        return Ok(HighlightTarget::Label(lc.key.clone()));
    }

    anyhow::bail!(
        "'{}' is neither a builtin column nor a defined label column",
        name
    )
}

fn resolve_node_highlight_target(
    name: &str,
    registry: &[NodeLabelColumn],
) -> Result<HighlightTarget> {
    if let Ok(builtin) = NodeColumn::from_str(name) {
        return Ok(HighlightTarget::Column(builtin.as_str().to_string()));
    }

    let norm = NodeColumn::normalize_column(name);
    if let Some(lc) = registry
        .iter()
        .find(|lc| NodeColumn::normalize_column(&lc.name) == norm)
    {
        return Ok(HighlightTarget::Label(lc.key.clone()));
    }

    anyhow::bail!(
        "'{}' is neither a builtin column nor a defined label column",
        name
    )
}

fn build_pod_highlight_rules(
    highlights: &[HighlightConfig],
    label_registry: &[PodLabelColumn],
) -> Result<Vec<HighlightRule>> {
    build_highlight_rules("pod", highlights, |name| {
        resolve_pod_highlight_target(name, label_registry)
    })
}

fn build_node_highlight_rules(
    highlights: &[HighlightConfig],
    label_registry: &[NodeLabelColumn],
) -> Result<Vec<HighlightRule>> {
    build_highlight_rules("node", highlights, |name| {
        resolve_node_highlight_target(name, label_registry)
    })
}

/// ### Pod カラムの設定決定フロー（優先順位つき）
///
/// CLI > Preset > Config Default > Built-in Default という優先順位。
///
/// 1. **CLI引数 `--pod-columns` が指定されている場合**
///
///    * `parse_pod_columns(...)` を呼び出して解析。
///    * 結果を `PodColumns` に変換して使用。
///    * 他の設定（preset/config）は無視される。
///
/// 2. **CLI引数 `--pod-columns-preset` が指定されている場合**
///
///    * 設定ファイルの `pod.column_presets` から該当プリセット名を検索。
///    * 見つからなければエラー（stderr に表示して終了）。
///    * プリセットに定義されたカラムリストを `PodColumns` に変換して使用。
///
/// 3. **設定ファイルに `pod.default_preset` が定義されている場合**
///
///    * `pod.column_presets` に該当プリセットが存在するか確認。
///    * 存在しない場合はエラー（stderr に表示して終了）。
///    * 定義されていればそのプリセットを使って `PodColumns` を構築。
///
/// 4. **上記いずれも指定されていない場合**
///
///    * None を返す。
///
fn build_pod_columns(
    cmd_pod_columns: Option<PodColumns>,
    cmd_pod_columns_preset: Option<String>,
    default_preset: &Option<String>,
    column_presets: &Option<HashMap<String, Vec<String>>>,
    pod_label_registry: &[PodLabelColumn],
) -> Result<Option<PodColumns>> {
    if let Some(columns) = cmd_pod_columns {
        return Ok(Some(columns));
    }

    if let Some(preset) = cmd_pod_columns_preset {
        let Some(presets) = column_presets else {
            anyhow::bail!("No pod column presets defined in config file, but '--pod-columns-preset' flag was used");
        };

        let Some(entries) = presets.get(&preset) else {
            anyhow::bail!("Pod column preset '{}' was specified via '--pod-columns-preset' but is not defined in config file", preset);
        };

        let columns = resolve_pod_columns(entries, pod_label_registry)?;
        return Ok(Some(columns));
    }

    if let Some(default_preset) = default_preset {
        let Some(presets) = column_presets else {
            anyhow::bail!(
                "No pod column presets defined in config file, but 'default_preset' is set"
            );
        };

        let Some(entries) = presets.get(default_preset) else {
            anyhow::bail!(
                "Default pod columns preset '{}' is set in config file but not defined in column_presets",
                default_preset
            );
        };

        let columns = resolve_pod_columns(entries, pod_label_registry)?;
        return Ok(Some(columns));
    }

    Ok(None)
}

fn build_node_columns(
    cmd_node_columns: Option<Vec<String>>,
    cmd_node_columns_preset: Option<String>,
    default_preset: &Option<String>,
    column_presets: &Option<HashMap<String, Vec<String>>>,
    node_label_registry: &[NodeLabelColumn],
) -> Result<Option<NodeColumns>> {
    if let Some(names) = cmd_node_columns {
        return Ok(Some(resolve_columns(&names, node_label_registry)?));
    }

    let Some(preset_name) = cmd_node_columns_preset.as_ref().or(default_preset.as_ref()) else {
        return Ok(None);
    };

    let Some(presets) = column_presets else {
        anyhow::bail!(
            "No node column presets defined in config file, but preset '{}' was requested",
            preset_name
        );
    };
    let Some(entries) = presets.get(preset_name) else {
        anyhow::bail!(
            "Node column preset '{}' is not defined in column_presets",
            preset_name
        );
    };

    Ok(Some(resolve_columns(entries, node_label_registry)?))
}

/// Build the label-column registry for Pod from config, erroring on builtin
/// name collisions or on duplicate label names whose headers would collapse
/// (e.g. `app` and `APP`). Duplicates are ambiguous in the dialog and break
/// filter matching because predicates are keyed by normalized header.
fn build_pod_label_registry(
    label_columns: &Option<Vec<LabelColumnConfig>>,
) -> Result<Vec<PodLabelColumn>> {
    let mut out: Vec<PodLabelColumn> = Vec::new();
    if let Some(defs) = label_columns {
        for def in defs {
            let norm = PodColumn::normalize_column(&def.name);
            if PodColumn::from_str(&norm).is_ok() {
                anyhow::bail!(
                    "label_columns name '{}' collides with a builtin column name",
                    def.name
                );
            }
            if let Some(existing) = out
                .iter()
                .find(|lc| PodColumn::normalize_column(&lc.name) == norm)
            {
                anyhow::bail!(
                    "label_columns name '{}' has the same header as previously defined '{}'",
                    def.name,
                    existing.name
                );
            }
            out.push(PodLabelColumn {
                name: def.name.clone(),
                key: def.label.clone(),
                header: def.name.to_uppercase(),
            });
        }
    }
    Ok(out)
}

/// Resolve column names (builtin or registry label, or "full") into PodColumns.
fn resolve_pod_columns(names: &[String], registry: &[PodLabelColumn]) -> Result<PodColumns> {
    if names.len() == 1 && PodColumn::normalize_column(&names[0]) == "full" {
        return Ok(PodColumns::full());
    }

    let mut specs = Vec::new();
    for name in names {
        let norm = PodColumn::normalize_column(name);
        if let Ok(builtin) = PodColumn::from_str(&norm) {
            specs.push(PodColumnSpec::Builtin(builtin));
        } else if let Some(lc) = registry
            .iter()
            .find(|lc| PodColumn::normalize_column(&lc.name) == norm)
        {
            specs.push(PodColumnSpec::Label {
                key: lc.key.clone(),
                header: lc.header.clone(),
            });
        } else {
            anyhow::bail!(
                "Pod column '{}' is neither a builtin column nor a defined label column",
                name
            );
        }
    }

    Ok(PodColumns::new(specs).ensure_name_column().dedup_columns())
}

/// Build the label-column registry from config, erroring on builtin name
/// collisions or on duplicate label names whose headers would collapse (e.g.
/// `zone` and `ZONE`). Duplicates are ambiguous in the dialog and break filter
/// matching because predicates are keyed by normalized header.
fn build_node_label_registry(
    label_columns: &Option<Vec<LabelColumnConfig>>,
) -> Result<Vec<NodeLabelColumn>> {
    let mut out: Vec<NodeLabelColumn> = Vec::new();
    if let Some(defs) = label_columns {
        for def in defs {
            let norm = NodeColumn::normalize_column(&def.name);
            if NodeColumn::from_str(&norm).is_ok() {
                anyhow::bail!(
                    "label_columns name '{}' collides with a builtin column name",
                    def.name
                );
            }
            if let Some(existing) = out
                .iter()
                .find(|lc| NodeColumn::normalize_column(&lc.name) == norm)
            {
                anyhow::bail!(
                    "label_columns name '{}' has the same header as previously defined '{}'",
                    def.name,
                    existing.name
                );
            }
            out.push(NodeLabelColumn {
                name: def.name.clone(),
                key: def.label.clone(),
                header: def.name.to_uppercase(),
            });
        }
    }
    Ok(out)
}

/// Build the label-column registry for Config from config, erroring on
/// builtin name collisions or duplicate label headers (same canonical name
/// would render two identical-looking columns and break filter matching).
fn build_config_label_registry(
    label_columns: &Option<Vec<LabelColumnConfig>>,
) -> Result<Vec<ConfigLabelColumn>> {
    let mut out: Vec<ConfigLabelColumn> = Vec::new();
    if let Some(defs) = label_columns {
        for def in defs {
            let norm = ConfigColumn::normalize_column(&def.name);
            if ConfigColumn::from_str(&norm).is_ok() {
                anyhow::bail!(
                    "label_columns name '{}' collides with a builtin column name",
                    def.name
                );
            }
            if let Some(existing) = out
                .iter()
                .find(|lc| ConfigColumn::normalize_column(&lc.name) == norm)
            {
                anyhow::bail!(
                    "label_columns name '{}' has the same header as previously defined '{}'",
                    def.name,
                    existing.name
                );
            }
            out.push(ConfigLabelColumn {
                name: def.name.clone(),
                key: def.label.clone(),
                header: def.name.to_uppercase(),
            });
        }
    }
    Ok(out)
}

/// Build the default Config columns for startup: all builtin defaults followed
/// by every label column registered in `registry`. `ensure_required` and
/// `dedup_columns` guarantee KIND/NAME are present and there are no duplicates.
fn build_default_config_columns(registry: &[ConfigLabelColumn]) -> ConfigColumns {
    let mut specs: Vec<ConfigColumnSpec> = DEFAULT_CONFIG_COLUMNS
        .iter()
        .copied()
        .map(ConfigColumnSpec::Builtin)
        .collect();
    for lc in registry {
        specs.push(ConfigColumnSpec::Label {
            key: lc.key.clone(),
            header: lc.header.clone(),
        });
    }
    ConfigColumns::new(specs).ensure_required().dedup_columns()
}

/// Build the label-column registry for Network from config, erroring on
/// builtin name collisions or duplicate label headers.
fn build_network_label_registry(
    label_columns: &Option<Vec<LabelColumnConfig>>,
) -> Result<Vec<NetworkLabelColumn>> {
    let mut out: Vec<NetworkLabelColumn> = Vec::new();
    if let Some(defs) = label_columns {
        for def in defs {
            let norm = NetworkColumn::normalize_column(&def.name);
            if NetworkColumn::from_str(&norm).is_ok() {
                anyhow::bail!(
                    "label_columns name '{}' collides with a builtin column name",
                    def.name
                );
            }
            if let Some(existing) = out
                .iter()
                .find(|lc| NetworkColumn::normalize_column(&lc.name) == norm)
            {
                anyhow::bail!(
                    "label_columns name '{}' has the same header as previously defined '{}'",
                    def.name,
                    existing.name
                );
            }
            out.push(NetworkLabelColumn {
                name: def.name.clone(),
                key: def.label.clone(),
                header: def.name.to_uppercase(),
            });
        }
    }
    Ok(out)
}

/// Build the default Network columns for startup: all builtin defaults
/// followed by every label column registered in `registry`. `ensure_required`
/// and `dedup_columns` guarantee KIND/NAME are present and there are no
/// duplicates.
fn build_default_network_columns(registry: &[NetworkLabelColumn]) -> NetworkColumns {
    let mut specs: Vec<NetworkColumnSpec> = DEFAULT_NETWORK_COLUMNS
        .iter()
        .copied()
        .map(NetworkColumnSpec::Builtin)
        .collect();
    for lc in registry {
        specs.push(NetworkColumnSpec::Label {
            key: lc.key.clone(),
            header: lc.header.clone(),
        });
    }
    NetworkColumns::new(specs).ensure_required().dedup_columns()
}

/// Resolve column names (builtin or registry label, or "full") into NodeColumns.
fn resolve_columns(names: &[String], registry: &[NodeLabelColumn]) -> Result<NodeColumns> {
    if names.len() == 1 && NodeColumn::normalize_column(&names[0]) == "full" {
        return Ok(NodeColumns::from_builtins(NodeColumn::all()));
    }

    let mut specs = Vec::new();
    for name in names {
        let norm = NodeColumn::normalize_column(name);
        if let Ok(builtin) = NodeColumn::from_str(&norm) {
            specs.push(NodeColumnSpec::Builtin(builtin));
        } else if let Some(lc) = registry
            .iter()
            .find(|lc| NodeColumn::normalize_column(&lc.name) == norm)
        {
            specs.push(NodeColumnSpec::Label {
                key: lc.key.clone(),
                header: lc.header.clone(),
            });
        } else {
            anyhow::bail!(
                "Column '{}' is neither a builtin column nor a defined label column",
                name
            );
        }
    }

    Ok(NodeColumns::new(specs).ensure_name_column().dedup_columns())
}

#[cfg(test)]
mod node_columns_tests {
    use super::*;
    use crate::features::node::{NodeColumn, NodeColumnSpec};

    fn presets() -> HashMap<String, Vec<String>> {
        HashMap::from([(
            "gpu".to_string(),
            vec!["name".to_string(), "mig".to_string(), "status".to_string()],
        )])
    }

    fn labels() -> Vec<LabelColumnConfig> {
        vec![LabelColumnConfig {
            name: "mig".to_string(),
            label: "nvidia.com/mig.config.state".to_string(),
        }]
    }

    fn registry() -> Vec<NodeLabelColumn> {
        build_node_label_registry(&Some(labels())).unwrap()
    }

    fn empty_registry() -> Vec<NodeLabelColumn> {
        Vec::new()
    }

    #[test]
    fn resolves_preset_with_builtin_and_label_interleaved() {
        let cols = build_node_columns(
            None,
            None,
            &Some("gpu".to_string()),
            &Some(presets()),
            &registry(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            cols.specs(),
            &[
                NodeColumnSpec::Builtin(NodeColumn::Name),
                NodeColumnSpec::Label {
                    key: "nvidia.com/mig.config.state".to_string(),
                    header: "MIG".to_string()
                },
                NodeColumnSpec::Builtin(NodeColumn::Status),
            ]
        );
    }

    #[test]
    fn cli_names_resolve_labels_and_take_precedence() {
        let cols = build_node_columns(
            Some(vec!["name".to_string(), "mig".to_string()]),
            Some("gpu".to_string()),
            &Some("gpu".to_string()),
            &Some(presets()),
            &registry(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            cols.specs(),
            &[
                NodeColumnSpec::Builtin(NodeColumn::Name),
                NodeColumnSpec::Label {
                    key: "nvidia.com/mig.config.state".to_string(),
                    header: "MIG".to_string()
                },
            ]
        );
    }

    #[test]
    fn none_when_no_preset() {
        let actual = build_node_columns(None, None, &None, &None, &empty_registry()).unwrap();
        assert!(actual.is_none());
    }

    #[test]
    fn error_on_unknown_name() {
        let presets = HashMap::from([(
            "p".to_string(),
            vec!["name".to_string(), "bogus".to_string()],
        )]);
        assert!(build_node_columns(
            None,
            None,
            &Some("p".to_string()),
            &Some(presets),
            &empty_registry()
        )
        .is_err());
    }

    #[test]
    fn error_on_label_name_colliding_with_builtin() {
        // build_node_columns はもう registry 構築をしない。collision の検出は
        // build_node_label_registry の責務に移った。
        let labels = vec![LabelColumnConfig {
            name: "status".to_string(),
            label: "x".to_string(),
        }];
        assert!(build_node_label_registry(&Some(labels)).is_err());
    }

    #[test]
    fn registry_errors_on_duplicate_label_header() {
        // 同じ name の重複は header が collapse して filter/dialog で曖昧になる → 拒否
        let dup = vec![
            LabelColumnConfig {
                name: "zone".to_string(),
                label: "topology.kubernetes.io/zone".to_string(),
            },
            LabelColumnConfig {
                name: "ZONE".to_string(),
                label: "topology.kubernetes.io/region".to_string(),
            },
        ];
        assert!(build_node_label_registry(&Some(dup)).is_err());
    }

    #[test]
    fn full_returns_all_builtins() {
        let cols = build_node_columns(
            Some(vec!["full".to_string()]),
            None,
            &None,
            &None,
            &empty_registry(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(cols.specs().len(), NodeColumn::all().count());
    }
}

#[cfg(test)]
mod pod_columns_tests {
    use super::*;
    use crate::features::pod::{PodColumn, PodColumnSpec};

    fn labels() -> Vec<LabelColumnConfig> {
        vec![LabelColumnConfig {
            name: "version".to_string(),
            label: "app.kubernetes.io/version".to_string(),
        }]
    }

    // build_pod_label_registry tests

    #[test]
    fn registry_empty_for_none() {
        let result = build_pod_label_registry(&None).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn registry_empty_for_empty_vec() {
        let result = build_pod_label_registry(&Some(vec![])).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn registry_builds_entry_with_uppercase_header() {
        let result = build_pod_label_registry(&Some(labels())).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "version");
        assert_eq!(result[0].key, "app.kubernetes.io/version");
        assert_eq!(result[0].header, "VERSION");
    }

    #[test]
    fn registry_errors_on_builtin_name_collision() {
        let colliding = vec![LabelColumnConfig {
            name: "status".to_string(),
            label: "x".to_string(),
        }];
        assert!(build_pod_label_registry(&Some(colliding)).is_err());
    }

    #[test]
    fn registry_errors_on_builtin_name_collision_ip() {
        let colliding = vec![LabelColumnConfig {
            name: "ip".to_string(),
            label: "y".to_string(),
        }];
        assert!(build_pod_label_registry(&Some(colliding)).is_err());
    }

    #[test]
    fn registry_errors_on_duplicate_label_header_exact() {
        let dup = vec![
            LabelColumnConfig {
                name: "app".to_string(),
                label: "app.kubernetes.io/name".to_string(),
            },
            LabelColumnConfig {
                name: "app".to_string(),
                label: "app.kubernetes.io/version".to_string(),
            },
        ];
        assert!(build_pod_label_registry(&Some(dup)).is_err());
    }

    #[test]
    fn registry_errors_on_duplicate_label_header_case_insensitive() {
        // `app` と `APP` は同じ header (APP) に collapse する → 拒否
        let dup = vec![
            LabelColumnConfig {
                name: "app".to_string(),
                label: "app.kubernetes.io/name".to_string(),
            },
            LabelColumnConfig {
                name: "APP".to_string(),
                label: "app.kubernetes.io/version".to_string(),
            },
        ];
        assert!(build_pod_label_registry(&Some(dup)).is_err());
    }

    #[test]
    fn registry_errors_on_duplicate_label_header_via_normalization() {
        // `my app` と `my-app` は normalize で同一視される → 拒否
        let dup = vec![
            LabelColumnConfig {
                name: "my app".to_string(),
                label: "k1".to_string(),
            },
            LabelColumnConfig {
                name: "my-app".to_string(),
                label: "k2".to_string(),
            },
        ];
        assert!(build_pod_label_registry(&Some(dup)).is_err());
    }

    // resolve_pod_columns tests

    #[test]
    fn resolve_builtin_only_names() {
        let registry = build_pod_label_registry(&None).unwrap();
        let cols =
            resolve_pod_columns(&["name".to_string(), "status".to_string()], &registry).unwrap();
        assert_eq!(
            cols.specs(),
            &[
                PodColumnSpec::Builtin(PodColumn::Name),
                PodColumnSpec::Builtin(PodColumn::Status),
            ]
        );
    }

    #[test]
    fn resolve_label_name_from_registry() {
        let registry = build_pod_label_registry(&Some(labels())).unwrap();
        let cols =
            resolve_pod_columns(&["name".to_string(), "version".to_string()], &registry).unwrap();
        assert_eq!(
            cols.specs(),
            &[
                PodColumnSpec::Builtin(PodColumn::Name),
                PodColumnSpec::Label {
                    key: "app.kubernetes.io/version".to_string(),
                    header: "VERSION".to_string(),
                },
            ]
        );
    }

    #[test]
    fn resolve_mixed_builtin_and_label() {
        let registry = build_pod_label_registry(&Some(labels())).unwrap();
        let cols = resolve_pod_columns(
            &[
                "status".to_string(),
                "version".to_string(),
                "ready".to_string(),
            ],
            &registry,
        )
        .unwrap();
        assert_eq!(
            cols.specs(),
            &[
                PodColumnSpec::Builtin(PodColumn::Name),
                PodColumnSpec::Builtin(PodColumn::Status),
                PodColumnSpec::Label {
                    key: "app.kubernetes.io/version".to_string(),
                    header: "VERSION".to_string(),
                },
                PodColumnSpec::Builtin(PodColumn::Ready),
            ]
        );
    }

    #[test]
    fn resolve_full_returns_all_builtins() {
        let registry = build_pod_label_registry(&None).unwrap();
        let cols = resolve_pod_columns(&["full".to_string()], &registry).unwrap();
        // PodColumns::full() uses PodColumn::iter() which yields all builtin variants
        assert!(!cols.specs().is_empty());
        assert!(cols
            .specs()
            .iter()
            .all(|s| matches!(s, PodColumnSpec::Builtin(_))));
    }

    #[test]
    fn resolve_errors_on_unknown_name() {
        let registry = build_pod_label_registry(&None).unwrap();
        assert!(resolve_pod_columns(&["bogus".to_string()], &registry).is_err());
    }

    #[test]
    fn resolve_ensure_name_column_adds_name_at_front() {
        // Specify status without name — ensure_name_column should prepend NAME
        let registry = build_pod_label_registry(&None).unwrap();
        let cols = resolve_pod_columns(&["status".to_string()], &registry).unwrap();
        assert_eq!(cols.specs()[0], PodColumnSpec::Builtin(PodColumn::Name));
    }

    #[test]
    fn resolve_dedup_columns_removes_duplicates() {
        let registry = build_pod_label_registry(&None).unwrap();
        let cols = resolve_pod_columns(
            &[
                "name".to_string(),
                "status".to_string(),
                "status".to_string(),
            ],
            &registry,
        )
        .unwrap();
        // STATUS should appear only once
        let status_count = cols
            .specs()
            .iter()
            .filter(|s| **s == PodColumnSpec::Builtin(PodColumn::Status))
            .count();
        assert_eq!(status_count, 1);
    }
}

#[cfg(test)]
mod highlight_rules_tests {
    use super::*;
    use crate::config::theme::ThemeStyleConfig;
    use crate::kube::table::HighlightTarget;

    fn legacy(status: &str) -> HighlightConfig {
        HighlightConfig {
            status: Some(status.to_string()),
            column: None,
            match_: None,
            style: ThemeStyleConfig::default(),
        }
    }

    fn generalized(column: &str, pattern: &str) -> HighlightConfig {
        HighlightConfig {
            status: None,
            column: Some(column.to_string()),
            match_: Some(pattern.to_string()),
            style: ThemeStyleConfig::default(),
        }
    }

    fn pod_registry() -> Vec<PodLabelColumn> {
        vec![PodLabelColumn {
            name: "version".to_string(),
            key: "app.kubernetes.io/version".to_string(),
            header: "VERSION".to_string(),
        }]
    }

    #[test]
    fn legacy形式はstatus列を対象にする() {
        let rules = build_pod_highlight_rules(&[legacy("Err")], &pod_registry()).unwrap();

        assert_eq!(
            rules[0].target,
            HighlightTarget::Column("Status".to_string())
        );
        assert_eq!(rules[0].regex.as_str(), "Err");
    }

    #[test]
    fn 一般形式でbuiltin列を名前解決する() {
        let rules =
            build_pod_highlight_rules(&[generalized("restarts", "^[0-9]+$")], &pod_registry())
                .unwrap();

        assert_eq!(
            rules[0].target,
            HighlightTarget::Column("Restarts".to_string())
        );
    }

    #[test]
    fn 一般形式でラベル列をレジストリから名前解決する() {
        let rules =
            build_pod_highlight_rules(&[generalized("version", "^v0")], &pod_registry()).unwrap();

        assert_eq!(
            rules[0].target,
            HighlightTarget::Label("app.kubernetes.io/version".to_string())
        );
    }

    #[test]
    fn 列名は正規化されて解決される() {
        // "Nominated Node" のように空白を含む指定でも解決できる
        let rules =
            build_pod_highlight_rules(&[generalized("Nominated Node", ".+")], &pod_registry())
                .unwrap();

        assert_eq!(
            rules[0].target,
            HighlightTarget::Column("Nominated Node".to_string())
        );
    }

    #[test]
    fn statusとcolumn併用はエラー() {
        let mut hi = legacy("Err");
        hi.column = Some("status".to_string());
        hi.match_ = Some("Err".to_string());

        let err = build_pod_highlight_rules(&[hi], &pod_registry()).unwrap_err();

        assert!(err.to_string().contains("pod highlight rule #1"), "{}", err);
    }

    #[test]
    fn columnにmatchが無ければエラー() {
        let hi = HighlightConfig {
            status: None,
            column: Some("status".to_string()),
            match_: None,
            style: ThemeStyleConfig::default(),
        };

        let err = build_pod_highlight_rules(&[hi], &pod_registry()).unwrap_err();

        assert!(err.to_string().contains("missing 'match'"), "{}", err);
    }

    #[test]
    fn matchにcolumnが無ければエラー() {
        let hi = HighlightConfig {
            status: None,
            column: None,
            match_: Some("Err".to_string()),
            style: ThemeStyleConfig::default(),
        };

        let err = build_pod_highlight_rules(&[hi], &pod_registry()).unwrap_err();

        assert!(err.to_string().contains("missing 'column'"), "{}", err);
    }

    #[test]
    fn 未知の列名はエラー() {
        let err = build_pod_highlight_rules(&[generalized("nosuchcolumn", "x")], &pod_registry())
            .unwrap_err();

        assert!(
            err.to_string().contains("neither a builtin column"),
            "{}",
            err
        );
    }

    #[test]
    fn 不正な正規表現はエラー() {
        let err =
            build_pod_highlight_rules(&[generalized("status", "([")], &pod_registry()).unwrap_err();

        assert!(
            err.to_string().contains("invalid highlight regex"),
            "{}",
            err
        );
    }

    #[test]
    fn node用のルールも構築できる() {
        let registry = vec![NodeLabelColumn {
            name: "mig".to_string(),
            key: "nvidia.com/mig.config.state".to_string(),
            header: "MIG".to_string(),
        }];

        let rules = build_node_highlight_rules(
            &[
                generalized("status", "NotReady"),
                generalized("mig", "true"),
            ],
            &registry,
        )
        .unwrap();

        assert_eq!(
            rules[0].target,
            HighlightTarget::Column("Status".to_string())
        );
        assert_eq!(
            rules[1].target,
            HighlightTarget::Label("nvidia.com/mig.config.state".to_string())
        );
    }
}
