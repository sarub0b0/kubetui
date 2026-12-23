use std::collections::BTreeMap;

use crate::ui::widget::LiteralItem;

#[derive(Debug, Default)]
pub struct SelectItems {
    items: BTreeMap<LiteralItem, bool>,
}

impl SelectItems {
    pub fn update_items<T>(&mut self, items: impl Into<Vec<T>>)
    where
        T: Into<LiteralItem>,
    {
        let old = self.items.clone();

        self.items = items
            .into()
            .into_iter()
            .map(|i| (i.into(), false))
            .collect();

        old.iter().for_each(|(k, v)| {
            if let Some(value) = self.items.get_mut(k) {
                *value = *v;
            }
        })
    }

    pub fn toggle_select_unselect(&mut self, key: &LiteralItem) {
        if let Some(value) = self.items.get_mut(key) {
            *value = !*value;
        }
    }

    #[allow(dead_code)]
    pub fn items(&self) -> Vec<&LiteralItem> {
        self.items.keys().collect()
    }

    pub fn selected_items(&self) -> Vec<LiteralItem> {
        Self::filter_items(&self.items, true)
    }

    pub fn unselected_items(&self) -> Vec<LiteralItem> {
        Self::filter_items(&self.items, false)
    }

    pub fn select_all(&mut self) {
        self.items.values_mut().for_each(|v| *v = true);
    }

    /// Replaces the selection with the given items.
    ///
    /// Clears every item first, then marks the given items as selected.
    /// Items absent from the list are still added as selected. Useful when
    /// the selection alone must be restored exactly before the list is
    /// refetched, such as when restoring after a context switch.
    pub fn replace_selected(&mut self, selected: Vec<LiteralItem>) {
        self.items.values_mut().for_each(|v| *v = false);

        for item in selected {
            self.items.insert(item, true);
        }
    }

    pub fn unselect_all(&mut self) {
        self.items.values_mut().for_each(|v| *v = false);
    }

    fn filter_items(items: &BTreeMap<LiteralItem, bool>, is_active: bool) -> Vec<LiteralItem> {
        items
            .iter()
            .filter_map(|(k, v)| {
                if *v == is_active {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    #[allow(dead_code)]
    pub fn select(&mut self, key: &LiteralItem) {
        if let Some(value) = self.items.get_mut(key) {
            *value = true;
        }
    }

    #[allow(dead_code)]
    pub fn unselect(&mut self, key: &LiteralItem) {
        if let Some(value) = self.items.get_mut(key) {
            *value = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn select_unselect_and_selected_items() {
        let mut items = SelectItems::default();

        items.update_items([
            "Item 0".to_string(),
            "Item 1".to_string(),
            "Item 2".to_string(),
            "Item 3".to_string(),
            "Item 4".to_string(),
            "Item 5".to_string(),
        ]);

        items.select(&"Item 2".to_string().into());
        items.select(&"Item 5".to_string().into());
        items.select(&"Item 4".to_string().into());

        let expected: Vec<LiteralItem> = vec![
            "Item 2".to_string().into(),
            "Item 4".to_string().into(),
            "Item 5".to_string().into(),
        ];

        assert_eq!(items.selected_items(), expected);

        items.unselect(&"Item 2".to_string().into());

        let expected: Vec<LiteralItem> =
            vec!["Item 4".to_string().into(), "Item 5".to_string().into()];

        assert_eq!(items.selected_items(), expected);
    }

    #[test]
    fn update_items() {
        let mut items = SelectItems::default();

        items.update_items([
            "Item 0".to_string(),
            "Item 1".to_string(),
            "Item 2".to_string(),
            "Item 3".to_string(),
            "Item 4".to_string(),
            "Item 5".to_string(),
        ]);

        items.select(&"Item 2".to_string().into());
        items.select(&"Item 5".to_string().into());
        items.select(&"Item 4".to_string().into());

        let expected: Vec<LiteralItem> = vec![
            "Item 2".to_string().into(),
            "Item 4".to_string().into(),
            "Item 5".to_string().into(),
        ];

        assert_eq!(items.selected_items(), expected);

        items.update_items([
            "Item 0".to_string(),
            "Item 1".to_string(),
            "Item 2".to_string(),
        ]);

        let expected: Vec<LiteralItem> = vec!["Item 2".to_string().into()];

        assert_eq!(items.selected_items(), expected);
    }

    #[test]
    fn replace_selected_clears_previous_selection() {
        let mut items = SelectItems::default();

        items.update_items([
            "Item 0".to_string(),
            "Item 1".to_string(),
            "Item 2".to_string(),
        ]);

        items.select(&"Item 0".to_string().into());
        items.select(&"Item 1".to_string().into());

        items.replace_selected(vec!["Item 2".to_string().into()]);

        let expected: Vec<LiteralItem> = vec!["Item 2".to_string().into()];

        assert_eq!(items.selected_items(), expected);
    }

    #[test]
    fn replace_selected_adds_items_not_in_the_list() {
        let mut items = SelectItems::default();

        items.update_items(["Item 0".to_string(), "Item 1".to_string()]);

        // Items not yet present in the list are still added as selected
        items.replace_selected(vec!["Item 9".to_string().into()]);

        let expected: Vec<LiteralItem> = vec!["Item 9".to_string().into()];

        assert_eq!(items.selected_items(), expected);
    }

    #[test]
    fn replace_selected_with_empty_vec_clears_selection() {
        let mut items = SelectItems::default();

        items.update_items(["Item 0".to_string(), "Item 1".to_string()]);

        items.select(&"Item 0".to_string().into());

        items.replace_selected(vec![]);

        assert!(items.selected_items().is_empty());
    }

    #[test]
    fn replaced_selection_survives_update_items() {
        let mut items = SelectItems::default();

        // Restore the selection while the list is still empty
        items.replace_selected(vec![
            "Item 1".to_string().into(),
            "Item 2".to_string().into(),
        ]);

        // Opening the dialog replaces the items with the fresh list. Items
        // present in the list keep their selection; absent ones are dropped.
        items.update_items([
            "Item 0".to_string(),
            "Item 1".to_string(),
            "Item 3".to_string(),
        ]);

        let expected: Vec<LiteralItem> = vec!["Item 1".to_string().into()];

        assert_eq!(items.selected_items(), expected);
    }
}
