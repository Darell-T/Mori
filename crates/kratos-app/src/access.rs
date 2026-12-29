use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, App, Context, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, Rgba, StatefulInteractiveElement, Styled, Window, div, point, px,
};

use crate::{
    assets::Icon,
    escape::back_to_typing,
    menu::{self, MenuState},
    motion,
    picker::ChipPlace,
    provider::Provider,
    theme,
    ui::toggle_switch,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Access {
    Ask,
    Approve,
    #[default]
    Yolo,
}

impl Access {
    pub(crate) const STRICTEST: Self = Self::Ask;
    pub(crate) const ALL: [Self; 3] = [Self::Ask, Self::Approve, Self::Yolo];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ask => "Ask me",
            Self::Approve => "Approve for me",
            Self::Yolo => "Yolo",
        }
    }

    pub(crate) fn detail(self, provider: Provider) -> &'static str {
        match self {
            Self::Ask if provider == Provider::Antigravity => {
                "Asks before every command. Antigravity edits files in the folder without asking."
            }
            Self::Ask => "Asks before every edit and command.",
            Self::Approve => "Edits the workspace on its own. Asks before risky commands.",
            Self::Yolo => "No sandbox. Runs everything without asking, unless you set a tool rule.",
        }
    }

    pub(crate) fn icon(self) -> Icon {
        match self {
            Self::Ask => Icon::LOCK,
            Self::Approve => Icon::SHIELD_CHECK,
            Self::Yolo => Icon::SHIELD_OFF,
        }
    }

    pub(crate) fn color(self) -> Rgba {
        match self {
            Self::Yolo => theme::dark_or_light(0xF0A23C, 0xB5650A),
            Self::Ask | Self::Approve => theme::text_soft(),
        }
    }
}

pub(crate) fn plan_color() -> Rgba {
    theme::dark_or_light(0x8FB3E8, 0x3366B0)
}

pub(crate) const PLAN_DETAIL: &str = "Reads and plans first. With Ask me it then waits for your go-ahead. Otherwise it starts on the plan by itself.";

#[derive(Clone, Copy, Debug)]
pub(crate) enum Pick {
    Access(Access),
    Plan(bool),
}

type OnPick = Rc<dyn Fn(Pick, &mut Window, &mut App)>;

pub(crate) struct AccessPicker {
    pub(crate) current: Access,
    pub(crate) provider: Provider,
    pub(crate) plan: bool,
    pub(crate) place: ChipPlace,
    menu: MenuState,
    rows: FocusHandle,
    on_pick: OnPick,
}

impl AccessPicker {
    pub(crate) fn new(on_pick: OnPick, cx: &mut Context<Self>) -> Self {
        Self {
            current: Access::default(),
            provider: Provider::default(),
            plan: false,
            place: ChipPlace::NewThread,
            menu: MenuState::Closed,
            rows: cx.focus_handle(),
            on_pick,
        }
    }
}

impl Render for AccessPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.menu == MenuState::Open;
        let current = self.current;
        let provider = self.provider;
        let (height, padding, radius, color) = match self.place {
            ChipPlace::Thread => (24., 4., 6., current.color()),
            ChipPlace::NewThread | ChipPlace::Settings => (28., 8., 8., theme::text_soft()),
        };
        let items = Access::ALL.into_iter().map(|access| {
            menu::described(
                access.name(),
                (access.icon(), access.color()),
                access.name(),
                access.detail(provider),
                access == current,
            )
            .on_click(cx.listener(move |picker, _, window, cx| {
                picker.menu = MenuState::Closed;
                (picker.on_pick)(Pick::Access(access), window, cx);
                back_to_typing(window, cx);
                cx.notify();
            }))
            .into_any_element()
        });
        let plan_enabled = self.plan;
        let plan_row = menu::described(
            "plan",
            (Icon::PLAN, plan_color()),
            "Plan mode",
            PLAN_DETAIL,
            false,
        )
        .debug_selector(|| "plan-switch".to_owned())
        .child(div().pt(px(1.)).child(toggle_switch(plan_enabled)))
        .on_click(cx.listener(move |picker, _, window, cx| {
            (picker.on_pick)(Pick::Plan(!plan_enabled), window, cx);
            cx.notify();
        }))
        .into_any_element();
        let (anchor, offset) = match self.place {
            ChipPlace::Thread => (Anchor::BottomRight, point(px(0.), px(-6.))),
            ChipPlace::NewThread | ChipPlace::Settings => {
                (Anchor::TopRight, point(px(0.), px(height + 10.)))
            }
        };
        let opening = cx.weak_entity();
        div()
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .when(plan_enabled, |row| {
                row.child(
                    div()
                        .id("plan-chip")
                        .h(px(height))
                        .px(px(padding))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(radius))
                        .cursor_pointer()
                        .text_color(plan_color())
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(cx.listener(|picker, _, window, cx| {
                            (picker.on_pick)(Pick::Plan(false), window, cx);
                            cx.notify();
                        }))
                        .child(Icon::PLAN.render(12., plan_color()))
                        .child("Plan"),
                )
            })
            .child(
                menu::opens_menu(
                    div()
                        .id("access")
                        .debug_selector(|| "access".to_owned())
                        .h(px(height))
                        .px(px(padding))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(radius))
                        .cursor_pointer()
                        .text_color(color)
                        .when(open, |button| button.bg(theme::hover()))
                        .hover(|style| style.bg(theme::hover())),
                    open,
                    &self.rows,
                    move |_, cx| {
                        opening
                            .update(cx, |picker, cx| {
                                picker.menu = MenuState::Open;
                                cx.notify();
                            })
                            .ok();
                    },
                )
                .child(current.icon().render(12., color))
                .child(div().child(current.name()).with_animation(
                    current.name(),
                    motion::appear(motion::QUICK_DURATION),
                    Styled::opacity,
                )),
            )
            .when(open, |button| {
                button.child(menu::corner_popover(
                    "access-menu",
                    anchor,
                    offset,
                    320.,
                    cx.listener(|picker, _, _, cx| {
                        picker.menu = MenuState::Closed;
                        cx.notify();
                    }),
                    [menu::arrow_key_rows(
                        &self.rows,
                        std::iter::once(menu::heading("Permissions").into_any_element())
                            .chain(items)
                            .chain([menu::separator().into_any_element(), plan_row]),
                    )],
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_me_says_antigravity_edits_without_asking_and_others_do_not() {
        let without_asking = |provider| Access::Ask.detail(provider).contains("without asking");
        assert!(without_asking(Provider::Antigravity));
        assert!(!without_asking(Provider::Claude));
        assert!(!without_asking(Provider::OpenAi));
    }
}
