pub mod theme;

use std::path::PathBuf;

use anyhow::Result;
use figment::{
    providers::{Env, Format, Serialized, Yaml},
    Figment,
};
use serde::{Deserialize, Serialize};

use theme::ThemeConfig;

#[derive(Debug, Default)]
pub enum ConfigLoadOption {
    #[default]
    Default,

    Path(PathBuf),
}

#[derive(Default, Debug, Deserialize, Serialize)]
pub struct LoggingConfig {
    pub max_lines: Option<usize>,
}

const DEFAULT_POLL_INTERVAL_SECS: u64 = 1;

fn default_poll_interval_secs() -> u64 {
    DEFAULT_POLL_INTERVAL_SECS
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PollingConfig {
    #[serde(default = "default_poll_interval_secs")]
    pub interval_secs: u64,
}

impl Default for PollingConfig {
    fn default() -> Self {
        Self {
            interval_secs: DEFAULT_POLL_INTERVAL_SECS,
        }
    }
}

#[derive(Default, Debug, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub theme: ThemeConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
    #[serde(default)]
    pub fallback_namespaces: Option<Vec<String>>,

    #[serde(default)]
    pub polling: PollingConfig,
}

impl Config {
    pub fn load(option: ConfigLoadOption) -> Result<Self> {
        let figment = Figment::new();

        let config = match option {
            ConfigLoadOption::Default => figment.merge(Serialized::defaults(Self::default())),
            ConfigLoadOption::Path(path) => {
                figment
                    .merge(Serialized::defaults(Self::default()))
                    .merge(Yaml::file(path))
            }
        }
        .merge(Env::prefixed("KUBETUI_").split("__"))
        .extract_lossy()?;

        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indoc::indoc;

    #[test]
    fn fallback_namespaces_が設定されている場合() {
        let yaml = indoc! {"
            fallback_namespaces:
              - production
              - staging
              - dev
        "};
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(
            config.fallback_namespaces,
            Some(vec![
                "production".to_string(),
                "staging".to_string(),
                "dev".to_string(),
            ])
        );
    }

    #[test]
    fn fallback_namespaces_が未設定の場合() {
        let yaml = indoc! {"
            logging:
              max_lines: 1000
        "};
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.fallback_namespaces, None);
    }

    #[test]
    fn polling_が未設定の場合はデフォルト1秒() {
        let yaml = indoc! {"
            logging:
              max_lines: 1000
        "};
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.polling.interval_secs, 1);
    }

    #[test]
    fn polling_interval_secsを設定できる() {
        let yaml = indoc! {"
            polling:
              interval_secs: 5
        "};
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.polling.interval_secs, 5);
    }

    #[test]
    fn pollingセクションが空でもデフォルトにフォールバックする() {
        let yaml = indoc! {"
            polling:
        "};
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.polling.interval_secs, 1);
    }

    #[test]
    fn fallback_namespaces_が空配列の場合() {
        let yaml = indoc! {"
            fallback_namespaces: []
        "};
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.fallback_namespaces, Some(vec![]));
    }

    #[test]
    fn 環境変数で_theme_node_default_preset_を上書きできる() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("KUBETUI_THEME__NODE__DEFAULT_PRESET", "wide");

            let config = Config::load(ConfigLoadOption::Default).unwrap();

            assert_eq!(config.theme.node.default_preset.as_deref(), Some("wide"));

            Ok(())
        });
    }
}
