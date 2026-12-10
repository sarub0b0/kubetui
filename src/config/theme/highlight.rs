use serde::{Deserialize, Serialize};

use super::ThemeStyleConfig;

/// Row coloring rule configuration shared by tabs that render resource
/// tables (Pod, Node).
///
/// Two forms are supported:
///
/// - Legacy: `status` — a regex matched against the `Status` column.
/// - Generalized: `column` + `match` — `column` names a builtin column or a
///   label column defined in `label_columns`, and `match` is the regex
///   matched against that column's value. The targeted column does not need
///   to be displayed.
///
/// Exactly one form must be used per entry; this is validated when the
/// configuration is loaded.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct HighlightConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,

    #[serde(rename = "match", default, skip_serializing_if = "Option::is_none")]
    pub match_: Option<String>,

    #[serde(flatten)]
    pub style: ThemeStyleConfig,
}
