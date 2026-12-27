use gpui::{
    Anchor, Context, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Window, div, point,
    prelude::FluentBuilder as _, px,
};
use kratos_protocol::ChatReviewChoice;

use crate::{
    escape::back_to_typing,
    menu::{self, MenuState},
    theme,
};

pub(crate) struct ChoseReview(pub(crate) ChatReviewChoice);

pub(crate) struct ReviewMenu {
    choice: ChatReviewChoice,
    menu: MenuState,
    rows: FocusHandle,
}

impl EventEmitter<ChoseReview> for ReviewMenu {}

impl ReviewMenu {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            choice: ChatReviewChoice::On,
            menu: MenuState::Closed,
            rows: cx.focus_handle(),
        }
    }

    pub(crate) fn show(&mut self, choice: ChatReviewChoice) {
        self.choice = choice;
    }

    pub(crate) fn label(&self) -> &'static str {
        match self.choice {
            ChatReviewChoice::On => "Reviewer on",
            ChatReviewChoice::SkipNext => "No review this time",
            ChatReviewChoice::Off => "Reviewer off",
        }
    }
}

fn row_words(choice: ChatReviewChoice) -> &'static str {
    match choice {
        ChatReviewChoice::On => "Review when it's done",
        ChatReviewChoice::SkipNext => "Skip this message",
        ChatReviewChoice::Off => "Off in this chat",
    }
}

impl Render for ReviewMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_open = self.menu == MenuState::Open;
        let rows = ChatReviewChoice::ALL.map(|choice| {
            menu::choice(
                choice.as_str(),
                None,
                row_words(choice),
                choice == self.choice,
            )
            .debug_selector(move || format!("review-choice-{}", choice.as_str()))
            .on_click(cx.listener(move |menu, _, window, cx| {
                menu.menu = MenuState::Closed;
                cx.emit(ChoseReview(choice));
                back_to_typing(window, cx);
                cx.notify();
            }))
            .into_any_element()
        });
        let opening = cx.weak_entity();
        let button = div()
            .id("review-choice")
            .debug_selector(|| "review-choice".to_owned())
            .h(px(24.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .text_color(theme::text_soft())
            .when(is_open, |button| button.bg(theme::hover()))
            .hover(|style| style.bg(theme::hover()))
            .child(self.label());
        div()
            .relative()
            .flex_none()
            .child(menu::opens_menu(
                button,
                is_open,
                &self.rows,
                move |_, cx| {
                    opening
                        .update(cx, |menu, cx| {
                            menu.menu = MenuState::Open;
                            cx.notify();
                        })
                        .ok();
                },
            ))
            .when(is_open, |button| {
                button.child(menu::corner_popover(
                    "review-menu",
                    Anchor::BottomRight,
                    point(px(0.), px(-6.)),
                    210.,
                    cx.listener(|menu, _, _, cx| {
                        menu.menu = MenuState::Closed;
                        cx.notify();
                    }),
                    [menu::arrow_key_rows(&self.rows, rows)],
                ))
            })
    }
}
