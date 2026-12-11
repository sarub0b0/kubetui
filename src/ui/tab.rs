use std::collections::HashMap;
use std::rc::Rc;

use super::{
    event::EventResult,
    util::{MousePosition, RectContainsPoint},
    widget::*,
};

use ratatui::{
    crossterm::event::{MouseButton, MouseEvent, MouseEventKind},
    layout::Rect,
    Frame,
};

pub use layout::*;

pub struct Tab<'a> {
    id: String,
    title: String,
    chunk: Rect,
    layout: TabLayout,
    widgets: Vec<Widget<'a>>,
    active_widget_index: usize,
    activatable_widget_indices: Vec<usize>,
    mouse_over_widget_index: Option<usize>,
    dragging_widget_index: Option<usize>,
    error_states: HashMap<String, Vec<String>>,
    error_theme: ErrorTheme,
    /// アクティブなウィジェットをタブ全体に広げるモード
    expanded: bool,
}

#[allow(dead_code)]
impl<'a> Tab<'a> {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        widgets: impl Into<Vec<Widget<'a>>>,
        layout: TabLayout,
    ) -> Self {
        let widgets: Vec<_> = widgets.into();

        let activatable_widget_indices = widgets
            .iter()
            .enumerate()
            .filter(|(_, w)| w.can_activate())
            .map(|(i, _)| i)
            .collect();

        Self {
            id: id.into(),
            title: title.into(),
            chunk: Rect::default(),
            layout,
            widgets,
            activatable_widget_indices,
            active_widget_index: 0,
            mouse_over_widget_index: None,
            dragging_widget_index: None,
            error_states: HashMap::new(),
            error_theme: ErrorTheme::default(),
            expanded: false,
        }
    }

    /// 指定ウィジェットのエラー状態を設定する。
    pub fn set_widget_error(&mut self, widget_id: &str, lines: Vec<String>) {
        self.error_states.insert(widget_id.to_string(), lines);
    }

    /// 指定ウィジェットのエラー状態をクリアする。
    pub fn clear_widget_error(&mut self, widget_id: &str) {
        self.error_states.remove(widget_id);
    }

    /// 指定ウィジェットがこのタブに含まれているかを返す。
    pub fn contains_widget(&self, widget_id: &str) -> bool {
        self.widgets.iter().any(|w| w.id() == widget_id)
    }

    /// エラーテーマを設定する（ビルダーパターン用）。
    pub fn error_theme(mut self, theme: ErrorTheme) -> Self {
        self.error_theme = theme;
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn chunks(&self, tab_size: Rect) -> Rc<[Rect]> {
        self.layout.split(tab_size)
    }

    pub fn as_ref_widgets(&self) -> Vec<&Widget<'a>> {
        self.widgets.iter().collect()
    }

    pub fn as_mut_widgets(&mut self) -> Vec<&mut Widget<'a>> {
        self.widgets.iter_mut().collect()
    }

    pub fn activate_next_widget(&mut self) {
        self.clear_mouse_over();

        self.active_widget_index =
            (self.active_widget_index + 1) % self.activatable_widget_indices.len();

        self.reflow();
    }

    pub fn activate_prev_widget(&mut self) {
        self.clear_mouse_over();

        let activatable_widget_len = self.activatable_widget_indices.len();

        self.active_widget_index =
            (self.active_widget_index + activatable_widget_len - 1) % activatable_widget_len;

        self.reflow();
    }

    pub fn active_widget_id(&self) -> &str {
        self.active_widget().id()
    }

    pub fn active_widget_mut(&mut self) -> &mut Widget<'a> {
        &mut self.widgets[self.active_widget_index]
    }

    pub fn active_widget(&self) -> &Widget<'a> {
        &self.widgets[self.active_widget_index]
    }

    pub fn update_chunk(&mut self, chunk: Rect) {
        self.chunk = chunk;
        self.reflow();
    }

    /// ウィジェットの配置を現在の状態に合わせて更新する。
    /// 拡大モードのときはアクティブなウィジェットだけをタブ全体に広げ、
    /// それ以外のときはレイアウト定義にしたがって配置する。
    fn reflow(&mut self) {
        if self.expanded {
            let index = self.active_widget_index;
            if let Some(widget) = self.widgets.get_mut(index) {
                widget.update_chunk(self.chunk);
            }
        } else {
            self.layout.update_chunk(self.chunk, &mut self.widgets);
        }
    }

    /// ウィジェットの拡大モードを切り替える。
    /// 拡大モードではアクティブなウィジェットがタブ全体に描画される。
    pub fn toggle_expansion(&mut self) {
        self.expanded = !self.expanded;

        self.reflow();
    }

    /// アクティブなウィジェットを含む分割要素の比率を `delta`
    /// パーセントポイント増減する。
    pub fn adjust_ratio(&mut self, delta: i16) {
        self.layout.adjust_ratio(
            self.active_widget_index,
            delta,
            self.chunk,
            &mut self.widgets,
        );

        // 拡大モードのときはアクティブなウィジェットをタブ全体に広げ直す
        self.reflow();
    }

    /// 分割比率の調整をリセットしてデフォルトに戻す。
    pub fn reset_ratio(&mut self) {
        self.layout.reset_ratio(self.chunk, &mut self.widgets);

        // 拡大モードのときはアクティブなウィジェットをタブ全体に広げ直す
        self.reflow();
    }

    pub fn activate_widget_by_id(&mut self, id: &str) {
        if let Some((index, _)) = self.widgets.iter().enumerate().find(|(_, w)| w.id() == id) {
            self.clear_mouse_over();

            self.active_widget_index = index;

            self.reflow();
        }
    }

    pub fn clear_mouse_over(&mut self) {
        self.mouse_over_widget_index = None;
    }

    pub fn find_widget(&self, id: &str) -> Option<&Widget<'a>> {
        self.widgets.iter().find(|w| w.id() == id)
    }

    pub fn find_widget_mut(&mut self, id: &str) -> Option<&mut Widget<'a>> {
        self.widgets.iter_mut().find(|w| w.id() == id)
    }

    pub fn on_mouse_event(&mut self, ev: MouseEvent) -> EventResult {
        let pos = ev.position();

        // 拡大モードではアクティブなウィジェットだけが描画されているため、
        // マウスイベントはすべてそのウィジェットに送る
        if self.expanded {
            let index = self.active_widget_index;
            return self.widgets[index].on_mouse_event(ev);
        }

        let active_widget_id = self.active_widget_id().to_string();

        let Some((index, id)) = self
            .as_mut_widgets()
            .iter_mut()
            .enumerate()
            .find(|(_, w)| w.chunk().contains_point(pos))
            .map(|(i, w)| (i, w.id().to_string()))
        else {
            return EventResult::Ignore;
        };

        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.dragging_widget_index = Some(index);

                if id != active_widget_id {
                    self.activate_widget_by_id(&id);
                }
            }
            MouseEventKind::Moved => {
                self.mouse_over_widget_index = Some(index);
            }

            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(dragging_index) = self.dragging_widget_index {
                    return self.widgets[dragging_index].on_mouse_event(ev);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let result = if let Some(dragging_index) = self.dragging_widget_index {
                    self.widgets[dragging_index].on_mouse_event(ev)
                } else {
                    EventResult::Ignore
                };

                self.dragging_widget_index = None;
                return result;
            }
            _ => {}
        }

        self.active_widget_mut().on_mouse_event(ev)
    }

    pub fn toggle_split_direction(&mut self) {
        self.layout
            .toggle_split_direction(self.chunk, &mut self.widgets);

        // 拡大モードのときはアクティブなウィジェットをタブ全体に広げ直す
        self.reflow();
    }
}

impl Tab<'_> {
    pub fn render(&mut self, f: &mut Frame) {
        let active_index = self.active_widget_index;
        let mouse_over_index = self.mouse_over_widget_index;
        let error_theme = &self.error_theme;
        let error_states = &self.error_states;
        let expanded = self.expanded;

        self.widgets.iter_mut().enumerate().for_each(|(i, w)| {
            // 拡大モードではアクティブなウィジェットだけを描画する
            if expanded && i != active_index {
                return;
            }

            let is_active = i == active_index;
            let is_mouse_over = mouse_over_index.is_some_and(|idx| idx == i);

            if let Some(error_lines) = error_states.get(w.id()) {
                let block = w
                    .widget_base()
                    .render_block(w.can_activate() && is_active, is_mouse_over);
                super::widget::render_widget_error(f, w.chunk(), block, error_lines, error_theme);
            } else {
                w.render(f, is_active, is_mouse_over);
            }
        });
    }
}

mod layout {
    use std::rc::Rc;

    use ratatui::layout::{Constraint, Direction, Layout, Rect};

    use super::{Widget, WidgetTrait as _};

    /// 分割比率の下限・上限 (%)。ウィジェットが極端に潰れないようにする。
    const RATIO_MIN: u16 = 20;
    const RATIO_MAX: u16 = 80;

    /// 比率調整の増減幅 (パーセントポイント)
    pub const RATIO_STEP: i16 = 10;

    pub struct TabLayout {
        /// Callback to generate the nested widget layout.
        /// The callback takes the current direction and returns the nested widget layout.
        layout_fn: Rc<dyn Fn(Direction) -> NestedWidgetLayout>,

        /// The current direction of the layout.
        current_direction: Direction,

        /// The current nested widget layout.
        current_layout: NestedWidgetLayout,

        /// ユーザーが調整したルート分割の比率 (先頭要素のパーセント)。
        /// None のときはレイアウト定義のデフォルトを使う。
        ratio: Option<u16>,
    }

    impl TabLayout {
        pub fn new<T>(layout_fn: T, direction: Direction) -> Self
        where
            T: Fn(Direction) -> NestedWidgetLayout + 'static,
        {
            let current_layout = (layout_fn)(direction);

            Self {
                layout_fn: Rc::new(layout_fn),
                current_direction: direction,
                current_layout,
                ratio: None,
            }
        }

        pub fn toggle_split_direction(&mut self, chunk: Rect, widgets: &mut [Widget<'_>]) {
            self.current_direction = match self.current_direction {
                Direction::Horizontal => Direction::Vertical,
                Direction::Vertical => Direction::Horizontal,
            };

            self.current_layout = self.update_layout();

            self.apply_ratio();

            self.update_chunk(chunk, widgets);
        }

        pub fn split(&self, chunk: Rect) -> Rc<[Rect]> {
            self.current_layout.split(chunk)
        }

        pub fn update_chunk(&mut self, chunk: Rect, widgets: &mut [Widget<'_>]) {
            self.current_layout.update_chunk(chunk, widgets);
        }

        fn update_layout(&self) -> NestedWidgetLayout {
            (self.layout_fn)(self.current_direction)
        }

        /// アクティブなウィジェットを含むルート要素の比率を `delta`
        /// パーセントポイント増減する。もう一方の要素は逆に増減する。
        ///
        /// ルート要素が2つのパーセント制約でない場合 (単一ウィジェットの
        /// タブなど) は何もしない。
        pub fn adjust_ratio(
            &mut self,
            active_widget_index: usize,
            delta: i16,
            chunk: Rect,
            widgets: &mut [Widget<'_>],
        ) {
            let constraints = self.current_layout.root_constraints();

            let [Constraint::Percentage(first), Constraint::Percentage(_)] = constraints else {
                return;
            };

            let Some(active_element) = self
                .current_layout
                .root_element_index_of(active_widget_index)
            else {
                return;
            };

            let base = self.ratio.unwrap_or(*first) as i16;

            let delta = match active_element {
                0 => delta,
                _ => -delta,
            };

            let new_ratio = (base + delta).clamp(RATIO_MIN as i16, RATIO_MAX as i16) as u16;

            self.ratio = Some(new_ratio);

            self.apply_ratio();

            self.update_chunk(chunk, widgets);
        }

        /// 比率の調整をリセットしてレイアウト定義のデフォルトに戻す。
        pub fn reset_ratio(&mut self, chunk: Rect, widgets: &mut [Widget<'_>]) {
            if self.ratio.is_none() {
                return;
            }

            self.ratio = None;

            self.current_layout = self.update_layout();

            self.update_chunk(chunk, widgets);
        }

        /// 調整済みの比率を現在のレイアウトに反映する。
        fn apply_ratio(&mut self) {
            let Some(ratio) = self.ratio else {
                return;
            };

            let constraints = self.current_layout.root_constraints();

            if matches!(
                constraints,
                [Constraint::Percentage(_), Constraint::Percentage(_)]
            ) {
                self.current_layout.override_root_constraints(vec![
                    Constraint::Percentage(ratio),
                    Constraint::Percentage(100 - ratio),
                ]);
            }
        }
    }

    pub enum LayoutElement {
        WidgetIndex(usize),
        NestedElement(NestedWidgetLayout),
    }

    pub struct NestedLayoutElement(pub Constraint, pub LayoutElement);

    pub struct NestedWidgetLayout {
        layout: Layout,
        constraints: Vec<Constraint>,
        elements: Vec<LayoutElement>,
    }

    impl Default for NestedWidgetLayout {
        fn default() -> Self {
            Self {
                layout: Layout::default().constraints([Constraint::Percentage(100)]),
                constraints: vec![Constraint::Percentage(100)],
                elements: Default::default(),
            }
        }
    }

    impl NestedWidgetLayout {
        pub fn direction(mut self, direction: Direction) -> Self {
            self.layout = self.layout.direction(direction);
            self
        }

        pub fn nested_widget_layout(
            mut self,
            nested_layout_elements: impl Into<Vec<NestedLayoutElement>>,
        ) -> Self {
            let configs: Vec<_> = nested_layout_elements.into();

            let (constraints, elements): (Vec<_>, Vec<_>) = configs
                .into_iter()
                .map(|NestedLayoutElement(constraint, element)| (constraint, element))
                .unzip();

            self.layout = self.layout.constraints(constraints.clone());
            self.constraints = constraints;
            self.elements = elements;

            self
        }

        /// ルート要素の制約を返す。
        pub fn root_constraints(&self) -> &[Constraint] {
            &self.constraints
        }

        /// ルート要素の制約を上書きする。要素の個数が変わらないこと。
        pub fn override_root_constraints(&mut self, constraints: Vec<Constraint>) {
            self.layout = std::mem::take(&mut self.layout).constraints(constraints.clone());
            self.constraints = constraints;
        }

        /// 指定したウィジェットを含むルート要素のインデックスを返す。
        /// ネストされたレイアウトの中も再帰的に探す。
        pub fn root_element_index_of(&self, widget_index: usize) -> Option<usize> {
            self.elements.iter().position(|element| {
                match element {
                    LayoutElement::WidgetIndex(i) => *i == widget_index,
                    LayoutElement::NestedElement(nested) => nested.contains_widget(widget_index),
                }
            })
        }

        fn contains_widget(&self, widget_index: usize) -> bool {
            self.elements.iter().any(|element| {
                match element {
                    LayoutElement::WidgetIndex(i) => *i == widget_index,
                    LayoutElement::NestedElement(nested) => nested.contains_widget(widget_index),
                }
            })
        }

        fn split(&self, chunk: Rect) -> Rc<[Rect]> {
            self.layout.split(chunk)
        }

        fn update_chunk(&mut self, chunk: Rect, widgets: &mut [Widget<'_>]) {
            let chunks = self.layout.split(chunk);

            chunks
                .iter()
                .zip(self.elements.iter_mut())
                .for_each(|(chunk, layout_element)| {
                    match layout_element {
                        LayoutElement::WidgetIndex(i) => widgets[*i].update_chunk(*chunk),
                        LayoutElement::NestedElement(element) => {
                            element.update_chunk(*chunk, widgets)
                        }
                    }
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::layout::{Constraint, Direction};

    use super::*;
    use crate::ui::widget::Text;

    /// Pod タブと同じ構造のレイアウトを作る。
    /// - ルート: [WidgetIndex(0), Nested([WidgetIndex(1), WidgetIndex(2)])]
    /// - Vertical: 45/55, Horizontal: 50/50
    fn pod_like_layout(direction: Direction) -> NestedWidgetLayout {
        let (first, second) = match direction {
            Direction::Horizontal => (Constraint::Percentage(50), Constraint::Percentage(50)),
            Direction::Vertical => (Constraint::Percentage(45), Constraint::Percentage(55)),
        };

        NestedWidgetLayout::default()
            .direction(direction)
            .nested_widget_layout([
                NestedLayoutElement(first, LayoutElement::WidgetIndex(0)),
                NestedLayoutElement(
                    second,
                    LayoutElement::NestedElement(
                        NestedWidgetLayout::default()
                            .direction(Direction::Vertical)
                            .nested_widget_layout([
                                NestedLayoutElement(
                                    Constraint::Length(3),
                                    LayoutElement::WidgetIndex(1),
                                ),
                                NestedLayoutElement(
                                    Constraint::Min(3),
                                    LayoutElement::WidgetIndex(2),
                                ),
                            ]),
                    ),
                ),
            ])
    }

    fn text_widget(id: &str) -> Widget<'static> {
        Text::builder().id(id).build().into()
    }

    fn pod_like_tab(direction: Direction) -> Tab<'static> {
        Tab::new(
            "test",
            "Test",
            vec![
                text_widget("widget-0"),
                text_widget("widget-1"),
                text_widget("widget-2"),
            ],
            TabLayout::new(pod_like_layout, direction),
        )
    }

    fn chunk_of(tab: &Tab, index: usize) -> Rect {
        tab.as_ref_widgets()[index].chunk()
    }

    mod ratio {
        use super::*;

        #[test]
        fn デフォルトの比率で分割される() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            assert_eq!(chunk_of(&tab, 0).height, 45);

            // ログ側 (55行) のうちクエリ入力が3行
            assert_eq!(chunk_of(&tab, 1).height, 3);
            assert_eq!(chunk_of(&tab, 2).height, 52);
        }

        #[test]
        fn ルート要素0のウィジェットがアクティブなとき要素0が増える() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            // widget-0 はルート要素0 → 45 + 10 = 55
            tab.activate_widget_by_id("widget-0");
            tab.adjust_ratio(RATIO_STEP);

            assert_eq!(chunk_of(&tab, 0).height, 55);
            assert_eq!(chunk_of(&tab, 1).height + chunk_of(&tab, 2).height, 45);
        }

        #[test]
        fn ルート要素1のウィジェットがアクティブなとき要素1が増える() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            // widget-2 はネストの中だがルート要素1に属する → 要素1が 55 + 10 = 65
            tab.activate_widget_by_id("widget-2");
            tab.adjust_ratio(RATIO_STEP);

            assert_eq!(chunk_of(&tab, 0).height, 35);
            assert_eq!(chunk_of(&tab, 1).height + chunk_of(&tab, 2).height, 65);
        }

        #[test]
        fn ネストされた入力ウィジェットでもルート要素が正しく解決される() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            // widget-1 (クエリ入力) もネスト経由でルート要素1
            tab.activate_widget_by_id("widget-1");
            tab.adjust_ratio(RATIO_STEP);

            assert_eq!(chunk_of(&tab, 0).height, 35);
        }

        #[test]
        fn 比率は上下限にクランプされる() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.activate_widget_by_id("widget-0");

            for _ in 0..10 {
                tab.adjust_ratio(RATIO_STEP);
            }

            assert_eq!(chunk_of(&tab, 0).height, 80);

            for _ in 0..20 {
                tab.adjust_ratio(-RATIO_STEP);
            }

            assert_eq!(chunk_of(&tab, 0).height, 20);
        }

        #[test]
        fn リセットでデフォルトに戻る() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.activate_widget_by_id("widget-0");
            tab.adjust_ratio(RATIO_STEP);
            assert_eq!(chunk_of(&tab, 0).height, 55);

            tab.reset_ratio();
            assert_eq!(chunk_of(&tab, 0).height, 45);
        }

        #[test]
        fn 分割方向を切り替えても比率が維持される() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            // 45 → 55 に調整
            tab.activate_widget_by_id("widget-0");
            tab.adjust_ratio(RATIO_STEP);

            // Horizontal に切り替え。デフォルトは 50/50 だが調整済みの 55 が引き継がれる
            tab.layout
                .toggle_split_direction(tab.chunk, &mut tab.widgets);

            assert_eq!(chunk_of(&tab, 0).width, 55);

            // ネスト内は縦積みなので各ウィジェットの幅は要素1の幅 (45) と同じ
            assert_eq!(chunk_of(&tab, 1).width, 45);
            assert_eq!(chunk_of(&tab, 2).width, 45);
        }

        #[test]
        fn 未調整なら方向切り替えでその方向のデフォルトになる() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.layout
                .toggle_split_direction(tab.chunk, &mut tab.widgets);

            assert_eq!(chunk_of(&tab, 0).width, 50);
        }
    }

    mod expansion {
        use super::*;

        #[test]
        fn 拡大するとアクティブなウィジェットがタブ全体に広がる() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.activate_widget_by_id("widget-2");
            tab.toggle_expansion();

            assert_eq!(chunk_of(&tab, 2), Rect::new(0, 0, 100, 100));
        }

        #[test]
        fn 拡大中にアクティブを切り替えると新しいウィジェットが全体に広がる() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.activate_widget_by_id("widget-2");
            tab.toggle_expansion();

            tab.activate_widget_by_id("widget-0");

            assert_eq!(chunk_of(&tab, 0), Rect::new(0, 0, 100, 100));
        }

        #[test]
        fn 拡大を解除するとレイアウトに戻る() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.activate_widget_by_id("widget-0");
            tab.toggle_expansion();
            tab.toggle_expansion();

            assert_eq!(chunk_of(&tab, 0).height, 45);
            assert_eq!(chunk_of(&tab, 2).height, 52);
        }

        #[test]
        fn 拡大中に分割方向を切り替えてもタブ全体に広がったまま() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.activate_widget_by_id("widget-2");
            tab.toggle_expansion();

            tab.toggle_split_direction();

            assert_eq!(chunk_of(&tab, 2), Rect::new(0, 0, 100, 100));
        }

        #[test]
        fn 拡大中に比率を調整してもタブ全体に広がったまま() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.activate_widget_by_id("widget-2");
            tab.toggle_expansion();

            tab.adjust_ratio(RATIO_STEP);

            assert_eq!(chunk_of(&tab, 2), Rect::new(0, 0, 100, 100));

            // 拡大を解除すると調整済みの比率が反映される
            tab.toggle_expansion();

            assert_eq!(chunk_of(&tab, 0).height, 35);
        }

        #[test]
        fn 拡大解除後も調整済みの比率が維持される() {
            let mut tab = pod_like_tab(Direction::Vertical);

            tab.update_chunk(Rect::new(0, 0, 100, 100));

            tab.activate_widget_by_id("widget-0");
            tab.adjust_ratio(RATIO_STEP);

            tab.toggle_expansion();
            tab.toggle_expansion();

            assert_eq!(chunk_of(&tab, 0).height, 55);
        }
    }
}
