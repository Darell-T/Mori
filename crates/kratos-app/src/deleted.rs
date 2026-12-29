use chrono::{DateTime, Datelike as _, Local, TimeDelta};
use gpui::{
    AnyElement, Div, FocusHandle, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};

use crate::{
    engine::{Saved, chosen_model},
    settings_page::{Change, OnChange, label, on_pick, section},
    sidebar::{OnSidebarAction, SidebarAction},
    theme, ui,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Note {
    Deleted,
    ComingBack,
    StillWorking,
    NotDeleted,
    NotBroughtBack,
}

impl Note {
    fn words(self) -> &'static str {
        match self {
            Self::Deleted => "Deleted",
            Self::ComingBack => "Bringing it back",
            Self::StillWorking => "Still working. Stop it before you delete it.",
            Self::NotDeleted => "Couldn't delete it. Try again.",
            Self::NotBroughtBack => "Couldn't bring it back. Try again from Settings.",
        }
    }
}

#[derive(Clone)]
pub(crate) struct UndoCard {
    pub(crate) title: SharedString,
    pub(crate) note: Note,
    pub(crate) focus: FocusHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UndoAction {
    Undo,
    Hover(bool),
}

pub(crate) fn undo_card(card: &UndoCard, on_action: &OnSidebarAction) -> AnyElement {
    let hover = on_action.clone();
    let undo = on_action.clone();
    let words = div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .truncate()
                .text_color(theme::text())
                .child(card.title.clone()),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::text_soft())
                .child(card.note.words()),
        );
    div()
        .id("undo-card")
        .debug_selector(|| "undo-card".into())
        .flex_none()
        .mb(px(6.))
        .pl(px(11.))
        .pr(px(6.))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::ink(0.1))
        .bg(theme::ink(0.04))
        .text_size(px(12.5))
        .line_height(px(17.))
        .on_hover(move |hovered, window, cx| {
            hover(SidebarAction::Undo(UndoAction::Hover(*hovered)), window, cx);
        })
        .child(words)
        .when(card.note == Note::Deleted, |row| {
            row.child(
                ui::pill_button("undo-delete", None, "Undo")
                    .h(px(28.))
                    .debug_selector(|| "undo-delete".into())
                    .track_focus(&card.focus)
                    .tab_index(0)
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|style| style.border_color(theme::ink(0.4)))
                    .on_click(move |_, window, cx| {
                        undo(SidebarAction::Undo(UndoAction::Undo), window, cx);
                    }),
            )
        })
        .into_any_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Return {
    NotAsked,
    OnItsWay,
    Failed,
}

#[derive(Clone)]
pub(crate) struct DeletedChat {
    pub(crate) saved: Saved,
    pub(crate) title: SharedString,
    pub(crate) coming_back: Return,
}

impl DeletedChat {
    fn detail(&self, now: DateTime<Local>) -> String {
        match self.coming_back {
            Return::OnItsWay => return "Bringing it back".into(),
            Return::Failed => return "Couldn't bring it back. Try again.".into(),
            Return::NotAsked => {}
        }
        let when = self
            .saved
            .details
            .archived_at
            .as_ref()
            .map_or_else(String::new, |at| {
                format!(" {}", day(DateTime::<Local>::from(at.instant()), now))
            });
        if self.saved.project.is_empty() {
            format!("Deleted{when}")
        } else {
            format!("{}, deleted{when}", self.saved.project)
        }
    }
}

fn day(then: DateTime<Local>, now: DateTime<Local>) -> String {
    if now - then < TimeDelta::minutes(1) {
        return "just now".into();
    }
    match (now.date_naive() - then.date_naive()).num_days() {
        ..=0 => "today".into(),
        1 => "yesterday".into(),
        _ if then.year() == now.year() => then.format("%B %-d").to_string(),
        _ => then.format("%B %-d, %Y").to_string(),
    }
}

#[derive(Clone, Default)]
pub(crate) enum DeletedChats {
    #[default]
    NotLoaded,
    Unavailable,
    Loaded(Vec<DeletedChat>),
}

impl DeletedChats {
    pub(crate) fn get_mut(&mut self, row: usize) -> Option<&mut DeletedChat> {
        match self {
            Self::Loaded(chats) => chats.get_mut(row),
            Self::NotLoaded | Self::Unavailable => None,
        }
    }
}

pub(crate) fn deleted_section(chats: &DeletedChats, on_change: &OnChange) -> Div {
    let quiet = |words: &'static str| {
        vec![
            div()
                .text_color(theme::text_muted())
                .child(words)
                .into_any_element(),
        ]
    };
    let rows = match chats {
        DeletedChats::NotLoaded => quiet("Looking for deleted threads"),
        DeletedChats::Unavailable => {
            quiet("Couldn't read your deleted threads. Kratos's engine isn't answering.")
        }
        DeletedChats::Loaded(chats) if chats.is_empty() => {
            quiet("Nothing here. Threads you delete show up in this list.")
        }
        DeletedChats::Loaded(chats) => {
            let now = Local::now();
            let row = |(row, chat)| deleted_row(row, chat, now, on_change);
            chats.iter().enumerate().map(row).collect()
        }
    };
    section(
        "Deleted threads",
        "Bring one back and it returns to its project.",
        rows,
    )
}

fn deleted_row(
    row: usize,
    chat: &DeletedChat,
    now: DateTime<Local>,
    on_change: &OnChange,
) -> AnyElement {
    let details = &chat.saved.details;
    let model = chosen_model(
        details.thread.provider,
        details.settings.model.as_ref(),
        None,
    );
    div()
        .debug_selector(move || format!("deleted-{row}"))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(model.logo(16.))
        .child(
            label(chat.title.clone(), chat.detail(now))
                .flex_1()
                .min_w_0(),
        )
        .when(chat.coming_back != Return::OnItsWay, |line| {
            line.child(
                ui::pill_button(("bring-back", row), None, "Bring back")
                    .debug_selector(move || format!("bring-back-{row}"))
                    .on_click(on_pick(on_change, Change::BringBack(row))),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    #[test]
    fn a_deleted_chat_says_the_day_it_was_deleted() {
        let at = |year, month, date, hour| {
            Local
                .with_ymd_and_hms(year, month, date, hour, 0, 0)
                .single()
                .expect("a real time")
        };
        let now = at(2026, 12, 24, 9);
        let said = [
            (now, "just now"),
            (at(2026, 12, 24, 1), "today"),
            (at(2026, 12, 23, 23), "yesterday"),
            (at(2026, 12, 20, 12), "December 20"),
            (at(2025, 3, 2, 12), "March 2, 2025"),
        ];
        for (then, words) in said {
            assert_eq!(day(then, now), words);
        }
    }
}
