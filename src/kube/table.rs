use std::collections::BTreeMap;

use anyhow::Result;
use ratatui::style::Style;
use regex::Regex;

use crate::kube::{
    apis::v1_table::{Table, TableRow},
    KubeClient,
    KubeClientRequest as _,
};

#[derive(Debug, Default)]
pub struct KubeTableRow {
    pub namespace: String,
    pub name: String,
    pub metadata: Option<BTreeMap<String, String>>,
    pub row: Vec<String>,
}

#[derive(Debug, Default)]
pub struct KubeTable {
    pub header: Vec<String>,
    pub rows: Vec<KubeTableRow>,
}

#[allow(dead_code)]
impl KubeTable {
    pub fn header(&self) -> &Vec<String> {
        &self.header
    }

    pub fn rows(&self) -> &Vec<KubeTableRow> {
        &self.rows
    }

    pub fn push_row(&mut self, row: impl Into<KubeTableRow>) {
        let row = row.into();

        debug_assert!(
            self.header.len() == row.row.len(),
            "Mismatch header({}) != row({})",
            self.header.len(),
            row.row.len()
        );

        self.rows.push(row);
    }

    pub fn update_rows(&mut self, rows: Vec<KubeTableRow>) {
        if !rows.is_empty() {
            for row in rows.iter() {
                debug_assert!(
                    self.header.len() == row.row.len(),
                    "Mismatch header({}) != row({})",
                    self.header.len(),
                    row.row.len()
                );
            }
        }

        self.rows = rows;
    }
}

#[allow(dead_code)]
pub fn insert_namespace_index(index: usize, len: usize) -> Option<usize> {
    if len != 1 {
        Some(index)
    } else {
        None
    }
}

pub fn insert_ns(namespaces: &[String]) -> bool {
    namespaces.len() != 1
}

/// Target attribute of a row highlight rule.
///
/// Values are resolved from the raw table response, independently of which
/// columns are displayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HighlightTarget {
    /// A server-side table column, referenced by its name in the table
    /// response (e.g. `"Status"`). The value is read from `row.cells`
    /// regardless of the displayed column set.
    Column(String),
    /// A metadata label key. The value is read from the object metadata
    /// embedded in the table response.
    Label(String),
}

/// A row coloring rule: rows whose target value matches `regex` are rendered
/// with `style`.
#[derive(Debug, Clone)]
pub struct HighlightRule {
    pub target: HighlightTarget,
    pub regex: Regex,
    pub style: Style,
}

/// Extract a label value from the object metadata embedded in a table row.
pub fn row_label_value<'a>(row: &'a TableRow, key: &str) -> Option<&'a str> {
    row.object
        .as_ref()?
        .0
        .get("metadata")?
        .get("labels")?
        .get(key)?
        .as_str()
}

/// Resolve the cell index of each rule's column target in the table
/// response, independently of the displayed columns.
///
/// Highlight targets are matched against the raw table response, so columns
/// that rules reference must be resolved even when they are not displayed.
/// A target absent from the response resolves to `None` and the rule simply
/// never matches — a cluster omitting a non-displayed wide column must not
/// fail the whole table. `Label` targets do not need a column (their value
/// comes from object metadata) and always yield `None` here.
pub fn resolve_highlight_column_indexes(
    table: &Table,
    rules: &[HighlightRule],
) -> Vec<Option<usize>> {
    rules
        .iter()
        .map(|rule| {
            match &rule.target {
                HighlightTarget::Column(name) => table.find_index(name),
                HighlightTarget::Label(_) => None,
            }
        })
        .collect()
}

/// Style of the first highlight rule matching the row, if any.
///
/// `column_indexes` are the per-rule cell indexes in the table response as
/// returned by [`resolve_highlight_column_indexes`].
pub fn matched_highlight_style(
    rules: &[HighlightRule],
    column_indexes: &[Option<usize>],
    row: &TableRow,
) -> Option<Style> {
    rules.iter().zip(column_indexes).find_map(|(rule, index)| {
        let value = match &rule.target {
            HighlightTarget::Column(_) => {
                index.and_then(|i| row.cells.get(i)).map(|v| v.to_string())
            }
            HighlightTarget::Label(key) => row_label_value(row, key).map(str::to_string),
        };

        value.filter(|v| rule.regex.is_match(v)).map(|_| rule.style)
    })
}

pub async fn get_resource_per_namespace<F>(
    client: &KubeClient,
    path: String,
    target_values: &[&str],
    create_cells: F,
) -> Result<Vec<KubeTableRow>>
where
    F: Fn(&TableRow, &[usize]) -> KubeTableRow,
{
    let table: Table = client.request_table(&path).await?;

    let indexes = table.find_indexes(target_values)?;

    Ok(table
        .rows
        .iter()
        .map(|row| (create_cells)(row, &indexes))
        .collect())
}

/// [`get_resource_per_namespace`] variant that additionally resolves
/// highlight rule targets against the table response, passing the per-rule
/// cell indexes to the cell builder.
pub async fn get_resource_per_namespace_with_highlights<F>(
    client: &KubeClient,
    path: String,
    target_values: &[&str],
    highlight_rules: &[HighlightRule],
    create_cells: F,
) -> Result<Vec<KubeTableRow>>
where
    F: Fn(&TableRow, &[usize], &[Option<usize>]) -> KubeTableRow,
{
    let table: Table = client.request_table(&path).await?;

    let indexes = table.find_indexes(target_values)?;

    let highlight_indexes = resolve_highlight_column_indexes(&table, highlight_rules);

    Ok(table
        .rows
        .iter()
        .map(|row| (create_cells)(row, &indexes, &highlight_indexes))
        .collect())
}

#[cfg(test)]
mod highlight_tests {
    use super::*;
    use crate::kube::apis::v1_table::Value;
    use k8s_openapi::apimachinery::pkg::runtime::RawExtension;
    use ratatui::style::Color;
    use serde_json::Value as JsonValue;

    fn make_row(cells: &[&str]) -> TableRow {
        TableRow {
            cells: cells
                .iter()
                .map(|c| Value(JsonValue::String(c.to_string())))
                .collect(),
            ..Default::default()
        }
    }

    fn make_row_with_labels(cells: &[&str], labels: &[(&str, &str)]) -> TableRow {
        let labels_json: serde_json::Map<String, JsonValue> = labels
            .iter()
            .map(|(k, v)| (k.to_string(), JsonValue::String(v.to_string())))
            .collect();
        let object = serde_json::json!({ "metadata": { "labels": labels_json } });
        TableRow {
            object: Some(RawExtension(object)),
            ..make_row(cells)
        }
    }

    fn make_table(column_names: &[&str]) -> Table {
        Table {
            column_definitions: column_names
                .iter()
                .map(|name| {
                    crate::kube::apis::v1_table::TableColumnDefinition {
                        name: name.to_string(),
                        r#type: String::new(),
                        format: String::new(),
                        description: String::new(),
                        priority: 0,
                    }
                })
                .collect(),
            ..Default::default()
        }
    }

    fn column_rule(column: &str, pattern: &str, color: Color) -> HighlightRule {
        HighlightRule {
            target: HighlightTarget::Column(column.to_string()),
            regex: Regex::new(pattern).unwrap(),
            style: Style::default().fg(color),
        }
    }

    fn label_rule(key: &str, pattern: &str, color: Color) -> HighlightRule {
        HighlightRule {
            target: HighlightTarget::Label(key.to_string()),
            regex: Regex::new(pattern).unwrap(),
            style: Style::default().fg(color),
        }
    }

    mod resolve_highlight_column_indexes {
        use super::*;

        #[test]
        fn 応答に存在する列はセル位置に解決される() {
            let table = make_table(&["Name", "Status", "Age"]);
            let rules = vec![column_rule("Status", "x", Color::Red)];

            let indexes = resolve_highlight_column_indexes(&table, &rules);

            assert_eq!(indexes, vec![Some(1)]);
        }

        #[test]
        fn 応答にない列はnoneになりエラーにならない() {
            // A cluster omitting a non-displayed wide column (e.g. a custom
            // apiserver without "Nominated Node") must not fail the table.
            let table = make_table(&["Name", "Age"]);
            let rules = vec![column_rule("Nominated Node", "x", Color::Red)];

            let indexes = resolve_highlight_column_indexes(&table, &rules);

            assert_eq!(indexes, vec![None]);
        }

        #[test]
        fn 複数ルールで同じ列は同じ位置に解決される() {
            let table = make_table(&["Name", "Status"]);
            let rules = vec![
                column_rule("Status", "x", Color::Red),
                column_rule("Status", "y", Color::Blue),
            ];

            let indexes = resolve_highlight_column_indexes(&table, &rules);

            assert_eq!(indexes, vec![Some(1), Some(1)]);
        }

        #[test]
        fn ラベルターゲットは列を解決しない() {
            let table = make_table(&["Name"]);
            let rules = vec![label_rule("app", "x", Color::Red)];

            let indexes = resolve_highlight_column_indexes(&table, &rules);

            assert_eq!(indexes, vec![None]);
        }
    }

    mod matched_highlight_style {
        use super::*;

        #[test]
        fn 表示列に含まれなくてもサーバ応答の列値でマッチする() {
            // Regression test for the display-dependence bug: the rule must
            // match on raw response data even when Status is not displayed.
            let table = make_table(&["Name", "Status"]);
            let rules = vec![column_rule("Status", "Err", Color::Red)];
            let indexes = resolve_highlight_column_indexes(&table, &rules);

            let row = make_row(&["web", "ErrImagePull"]);

            let style = matched_highlight_style(&rules, &indexes, &row);

            assert_eq!(style, Some(Style::default().fg(Color::Red)));
        }

        #[test]
        fn 列が応答になければマッチしない() {
            let rules = vec![column_rule("Status", "Err", Color::Red)];
            let indexes = vec![None];
            let row = make_row(&["ErrImagePull"]);

            assert_eq!(matched_highlight_style(&rules, &indexes, &row), None);
        }

        #[test]
        fn マッチしなければnone() {
            let rules = vec![column_rule("Status", "Err", Color::Red)];
            let indexes = vec![Some(0)];
            let row = make_row(&["Running"]);

            assert_eq!(matched_highlight_style(&rules, &indexes, &row), None);
        }

        #[test]
        fn ラベルの値でマッチする() {
            let rules = vec![label_rule(
                "app.kubernetes.io/version",
                "^v0\\.",
                Color::Yellow,
            )];
            let indexes = vec![None];
            let row = make_row_with_labels(&["web"], &[("app.kubernetes.io/version", "v0.9.1")]);

            let style = matched_highlight_style(&rules, &indexes, &row);

            assert_eq!(style, Some(Style::default().fg(Color::Yellow)));
        }

        #[test]
        fn ラベルが存在しなければマッチしない() {
            let rules = vec![label_rule("missing", "x", Color::Yellow)];
            let indexes = vec![None];
            let row = make_row_with_labels(&["web"], &[("app", "x")]);

            assert_eq!(matched_highlight_style(&rules, &indexes, &row), None);
        }

        #[test]
        fn 先にマッチしたルールが優先される() {
            let rules = vec![
                column_rule("Status", "Err", Color::Red),
                column_rule("Status", "o", Color::Blue),
            ];
            let indexes = vec![Some(0), Some(0)];
            let row = make_row(&["Error"]);

            let style = matched_highlight_style(&rules, &indexes, &row);

            assert_eq!(style, Some(Style::default().fg(Color::Red)));
        }
    }
}
