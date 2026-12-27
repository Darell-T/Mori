use gpui::{
    AnyElement, App, ClickEvent, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::{assets::Icon, settings_page::row, theme};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Fold {
    #[default]
    Folded,
    Open,
}

impl Fold {
    pub(crate) fn other(self) -> Self {
        match self {
            Self::Folded => Self::Open,
            Self::Open => Self::Folded,
        }
    }
}

pub(crate) struct UnfoldingRow {
    pub(crate) name: &'static str,
    pub(crate) title: &'static str,
    pub(crate) detail: &'static str,
    pub(crate) summary: AnyElement,
    pub(crate) fold: Fold,
    pub(crate) rows: Vec<AnyElement>,
}

impl UnfoldingRow {
    pub(crate) fn draw(
        self,
        open_or_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let (icon, summary, rows) = match self.fold {
            Fold::Folded => (Icon::CHEVRON_RIGHT, Some(self.summary), None),
            Fold::Open => (Icon::CHEVRON_DOWN, None, Some(self.rows)),
        };
        let end = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .text_color(theme::text_muted())
            .children(summary)
            .child(icon.render(12., theme::text_muted()));
        let name = self.name;
        let head = div()
            .id(name)
            .debug_selector(|| name.to_owned())
            .tab_index(0)
            .cursor_pointer()
            .on_click(open_or_close)
            .child(row(self.title, self.detail, end));
        let rows = rows.map(|rows| {
            div()
                .pt(px(10.))
                .pb(px(6.))
                .pl(px(16.))
                .flex()
                .flex_col()
                .gap(px(14.))
                .children(rows)
        });
        div()
            .flex()
            .flex_col()
            .child(head)
            .children(rows)
            .into_any_element()
    }
}
