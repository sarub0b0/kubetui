use std::collections::HashMap;

use ratatui::style::Color;
use serde::{Deserialize, Serialize};

use super::{HighlightConfig, LabelColumnConfig, ThemeStyleConfig};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct PodThemeConfig {
    #[serde(default = "default_highlights")]
    pub highlights: Vec<HighlightConfig>,

    pub default_preset: Option<String>,

    pub column_presets: Option<HashMap<String, Vec<String>>>,

    pub label_columns: Option<Vec<LabelColumnConfig>>,
}

impl Default for PodThemeConfig {
    fn default() -> Self {
        Self {
            highlights: default_highlights(),
            default_preset: None,
            column_presets: None,
            label_columns: None,
        }
    }
}

fn default_highlights() -> Vec<HighlightConfig> {
    vec![
        HighlightConfig {
            status: Some(r"(Completed|Evicted)".to_string()),
            column: None,
            match_: None,
            style: ThemeStyleConfig {
                fg_color: Some(Color::DarkGray),
                ..Default::default()
            },
        },
        HighlightConfig {
            status: Some(r"(BackOff|Err|Unknown)".to_string()),
            column: None,
            match_: None,
            style: ThemeStyleConfig {
                fg_color: Some(Color::Red),
                ..Default::default()
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn deserializes_legacy_status_highlight() {
        let json = r#"{
            "highlights": [{ "status": "(Completed|Evicted)", "fg_color": "darkgray" }]
        }"#;
        let cfg: PodThemeConfig = serde_json::from_str(json).unwrap();
        let hi = &cfg.highlights[0];
        assert_eq!(hi.status.as_deref(), Some("(Completed|Evicted)"));
        assert_eq!(hi.column, None);
        assert_eq!(hi.match_, None);
    }

    #[test]
    fn deserializes_generalized_highlight() {
        let json = r#"{
            "highlights": [{ "column": "version", "match": "^v0", "fg_color": "yellow" }]
        }"#;
        let cfg: PodThemeConfig = serde_json::from_str(json).unwrap();
        let hi = &cfg.highlights[0];
        assert_eq!(hi.status, None);
        assert_eq!(hi.column.as_deref(), Some("version"));
        assert_eq!(hi.match_.as_deref(), Some("^v0"));
    }

    #[test]
    fn default_highlights_use_legacy_form() {
        let cfg = PodThemeConfig::default();
        assert!(cfg.highlights.iter().all(|hi| hi.status.is_some()));
    }

    #[test]
    fn deserializes_label_columns_and_string_presets() {
        let json = r#"{
            "column_presets": { "wide": ["name", "status", "version"] },
            "label_columns": [{ "name": "version", "label": "app.kubernetes.io/version" }]
        }"#;
        let cfg: PodThemeConfig = serde_json::from_str(json).unwrap();
        assert_eq!(
            cfg.column_presets.as_ref().unwrap().get("wide").unwrap(),
            &vec![
                "name".to_string(),
                "status".to_string(),
                "version".to_string()
            ]
        );
        let labels = cfg.label_columns.as_ref().unwrap();
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].name, "version");
        assert_eq!(labels[0].label, "app.kubernetes.io/version");
    }
}
