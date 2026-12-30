use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::{
    answers::{DecidedAnswer, Decision},
    markdown::{self, Scope, without_backticks},
    plan::{PlanWork, Proposal, Step},
    theme,
    ui::{self, hint},
};

const TEXT_SIZE: f32 = 12.8;
const LEAD_ID: usize = 0;
const REST_ID: usize = 1;
const FIRST_STEP_ID: usize = 2;
const NOT_IN_THE_CHAT: usize = usize::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanAct {
    Approve,
    Revise,
    ChangeDecision(usize),
}

type OnPlanAct = Rc<dyn Fn(PlanAct, &mut Window, &mut App)>;

pub(crate) struct Contents<'a> {
    pub(crate) plan: &'a Proposal,
    pub(crate) work: PlanWork,
    pub(crate) decisions: &'a [Decision],
    pub(crate) scroll: &'a ScrollHandle,
    pub(crate) room_below: f32,
}

pub(crate) fn plan_tab(contents: &Contents, scope: &Scope, act: &OnPlanAct) -> impl IntoElement {
    let plan = contents.plan;
    let scope = Scope {
        text_size: TEXT_SIZE,
        selection: None,
        ..*scope
    };
    let words = |text: &str, id: usize| {
        (!text.is_empty()).then(|| {
            div()
                .pb(px(15.))
                .child(markdown::render(text, (NOT_IN_THE_CHAT, id), &scope))
        })
    };
    let steps = plan
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| step_row(index, step, index + 1 == plan.steps.len(), &scope));
    div()
        .debug_selector(|| "plan-tab".to_owned())
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .id("plan-words")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(contents.scroll)
                .px(px(20.))
                .py(px(18.))
                .flex()
                .flex_col()
                .child(small("Proposed plan".into()).pb(px(4.)))
                .child(
                    div()
                        .pb(px(8.))
                        .text_size(px(15.5))
                        .line_height(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(plan.title.clone()),
                )
                .children(words(&plan.lead, LEAD_ID))
                .children(decisions(contents, act))
                .when(!plan.steps.is_empty(), |page| {
                    page.child(section(format!(
                        "{} ({})",
                        plan.steps_heading,
                        plan.steps.len()
                    )))
                })
                .children(steps)
                .children(words(&plan.rest, REST_ID).map(|rest| rest.pt(px(16.)))),
        )
        .child(foot(contents, act))
}

fn small(text: SharedString) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_faint())
        .child(text)
}

fn section(label: String) -> Div {
    small(label.into())
        .pb(px(7.))
        .mb(px(6.))
        .border_b_1()
        .border_color(theme::divider())
}

fn decisions(contents: &Contents, act: &OnPlanAct) -> Option<Div> {
    if contents.decisions.is_empty() {
        return None;
    }
    let is_open = contents.work == PlanWork::WaitsForYou;
    let last = contents.decisions.len() - 1;
    let rows = contents
        .decisions
        .iter()
        .enumerate()
        .map(|(index, decision)| {
            let act = act.clone();
            let can_change = is_open && decision.answer != DecidedAnswer::Secret;
            div()
                .id(("decision", index))
                .debug_selector(move || format!("decision-{index}"))
                .mx(px(-6.))
                .px(px(6.))
                .py(px(7.))
                .flex()
                .items_start()
                .gap(px(16.))
                .text_size(px(12.5))
                .line_height(px(18.))
                .when(index < last, |row| {
                    row.border_b_1().border_color(theme::divider())
                })
                .tooltip(hint(without_backticks(&decision.item.question)))
                .child(
                    div()
                        .flex_none()
                        .max_w(gpui::relative(0.5))
                        .truncate()
                        .text_color(theme::text_muted())
                        .child(without_backticks(&decision.topic())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_right()
                        .font_weight(FontWeight::MEDIUM)
                        .child(without_backticks(&decision.answer.label())),
                )
                .when(can_change, |row| {
                    row.rounded(px(5.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(move |_, window, cx| {
                            act(PlanAct::ChangeDecision(index), window, cx);
                        })
                })
        });
    let heading = div()
        .flex()
        .justify_between()
        .pb(px(3.))
        .child(small(format!("Decisions ({})", last + 1).into()))
        .when(is_open, |heading| {
            heading.child(small("Click one to change it".into()).font_weight(FontWeight::NORMAL))
        });
    Some(
        div()
            .pb(px(18.))
            .flex()
            .flex_col()
            .child(heading)
            .children(rows),
    )
}

fn step_row(index: usize, step: &Step, is_last: bool, scope: &Scope) -> Div {
    let id = FIRST_STEP_ID + index * 2;
    div()
        .py(px(9.))
        .flex()
        .gap(px(11.))
        .when(!is_last, |row| {
            row.border_b_1().border_color(theme::divider())
        })
        .child(
            div()
                .w(px(20.))
                .flex_none()
                .pt(px(2.))
                .font_family(theme::MONO_FONT)
                .text_size(px(11.5))
                .text_color(theme::text_faint())
                .child(format!("{:02}", index + 1)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(markdown::render(
                    &format!("**{}**", step.title),
                    (NOT_IN_THE_CHAT, id),
                    scope,
                ))
                .when(!step.detail.is_empty(), |body| {
                    body.child(markdown::render(
                        &step.detail,
                        (NOT_IN_THE_CHAT, id + 1),
                        scope,
                    ))
                }),
        )
}

fn foot(contents: &Contents, act: &OnPlanAct) -> impl IntoElement {
    let press = |to: PlanAct| {
        let act = act.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| act(to, window, cx)
    };
    let choices: Vec<AnyElement> = match contents.work {
        PlanWork::WaitsForYou => vec![
            ui::primary_button("approve-plan", "Approve and build")
                .debug_selector(|| "approve-plan".to_owned())
                .on_click(press(PlanAct::Approve))
                .into_any_element(),
            ui::text_button("revise-plan", "Revise")
                .debug_selector(|| "revise-plan".to_owned())
                .tooltip(hint("Tell the agent what to change"))
                .on_click(press(PlanAct::Revise))
                .into_any_element(),
        ],
        PlanWork::BeingWritten => vec![state_line("The agent is still working on this plan")],
        PlanWork::Building => vec![state_line("Building this plan now")],
        PlanWork::BuildFailed => vec![
            state_line("The build stopped with an error"),
            div().flex_1().into_any_element(),
            ui::primary_button("build-again", "Build again")
                .debug_selector(|| "build-again".to_owned())
                .on_click(press(PlanAct::Approve))
                .into_any_element(),
        ],
        PlanWork::Started => vec![state_line("The agent has worked on this plan")],
    };
    div()
        .flex_none()
        .px(px(14.))
        .pt(px(9.))
        .pb(px(9. + contents.room_below))
        .flex()
        .items_center()
        .gap(px(8.))
        .border_t_1()
        .border_color(theme::divider())
        .children(choices)
}

fn state_line(text: &'static str) -> AnyElement {
    div()
        .h(px(28.))
        .min_w_0()
        .truncate()
        .flex()
        .items_center()
        .text_size(px(12.))
        .text_color(theme::text_soft())
        .child(text)
        .into_any_element()
}
