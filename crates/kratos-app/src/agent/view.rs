use std::time::Duration;

use gpui::ElementId;

use super::*;
use crate::ui;

pub(crate) type OpenFile = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    OpenLink(crate::file_link::FileLink),
    Toggle(usize),
    Fold,
    Answer(Answer),
    Copy,
    CopyText {
        key: SharedString,
        text: SharedString,
    },
    Retry,
    Edit,
}

pub(crate) fn copy_key(entry: usize) -> SharedString {
    format!("entry-{entry}").into()
}

pub(crate) type OnAct = Rc<dyn Fn(usize, Act, &mut Window, &mut App)>;

pub(crate) struct Position {
    pub(crate) entry: usize,
    pub(crate) is_last: bool,
    pub(crate) prompt: Prompt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prompt {
    YourMessage,
    NoMessage,
}

pub(crate) fn turn(
    turn: &Turn,
    Position {
        entry,
        is_last,
        prompt,
    }: Position,
    scope: &Scope,
) -> impl IntoElement {
    let (shown, status) = turn.progress(scope.folder);
    let group: SharedString = format!("turn-{entry}").into();
    let parts = steps::rows(turn, shown, entry, scope);
    let over = matches!(status, Status::Done | Status::Stopped);
    let copy_and_retry = [(Icon::COPY, Act::Copy), (Icon::RETRY, Act::Retry)];
    let offered = match prompt {
        Prompt::YourMessage => &copy_and_retry[..],
        Prompt::NoMessage => &copy_and_retry[..1],
    };
    div()
        .id(("turn", entry))
        .group(group.clone())
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(parts)
        .children(steps::work_on_now(turn, entry, scope))
        .when(status == Status::Stopped, |turn| turn.child(stopped()))
        .when(over, |turn| {
            turn.child(actions(entry, offered, is_last, group, scope))
        })
}

fn stopped() -> Div {
    status_row(Icon::STOP.render(11., theme::text_faint()))
        .text_color(theme::text_faint())
        .child("Stopped")
}

pub(super) fn worked_for(worked: Duration) -> String {
    format!(
        "Worked for {}",
        steps::in_two_units(worked.as_secs().max(1))
    )
}

pub(super) fn part(
    shown: Shown,
    index: usize,
    turn: &Turn,
    entry: usize,
    scope: &Scope,
) -> AnyElement {
    match shown {
        Shown::Thinking { seconds, done } => {
            thinking(seconds, done, scope.agent_color).into_any_element()
        }
        Shown::Call(_) => div().into_any_element(),
        Shown::Ask {
            command,
            reason,
            answer,
        } => ask(command, reason, answer, (entry, index), scope.act),
        Shown::Trouble { step, trouble } => crate::trouble::trouble_pill(
            &trouble,
            crate::trouble::Fold::of(turn.is_step_open(step)),
            (entry, index, step),
            scope,
        )
        .into_any_element(),
        Shown::Said { part, note } => crate::thread_view::note(&note, (entry, part), index, scope),
        Shown::Text(text) => div()
            .py(px(4.))
            .child(markdown::render(&text, (entry, index), scope))
            .into_any_element(),
    }
}

pub(crate) fn copy_note(
    (entry, part): (usize, usize),
    text: SharedString,
    group: SharedString,
    scope: &Scope,
) -> impl IntoElement {
    let key: SharedString = format!("note-{entry}-{part}").into();
    let copied = scope.copied == Some(&key);
    let icon = if copied { Icon::CHECK } else { Icon::COPY };
    let act = scope.act.clone();
    action_button(SharedString::from(format!("copy-{key}")), icon)
        .debug_selector(|| format!("copy-{key}"))
        .when(!copied, |button| {
            button
                .invisible()
                .group_hover(group, |style| style.visible())
        })
        .on_click(move |_, window, cx| {
            let copy = Act::CopyText {
                key: key.clone(),
                text: text.clone(),
            };
            act(entry, copy, window, cx);
        })
}

fn action_button(id: impl Into<ElementId>, icon: Icon) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .child(icon.render(13., theme::text_muted()))
}

pub(crate) fn actions(
    entry: usize,
    buttons: &[(Icon, Act)],
    pinned: bool,
    group: SharedString,
    scope: &Scope,
) -> Div {
    let copied = scope.copied == Some(&copy_key(entry));
    div()
        .flex()
        .gap(px(2.))
        .when(!pinned && !copied, |row| {
            row.invisible().group_hover(group, |style| style.visible())
        })
        .children(
            buttons
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, (icon, what))| {
                    let act = scope.act.clone();
                    let icon = if copied && what == Act::Copy {
                        Icon::CHECK
                    } else {
                        icon
                    };
                    action_button((SharedString::from(format!("action-{entry}")), index), icon)
                        .debug_selector(|| format!("action-{entry}-{index}"))
                        .on_click(move |_, window, cx| act(entry, what.clone(), window, cx))
                }),
        )
}

pub(crate) fn status_row(icon: impl IntoElement) -> Div {
    div()
        .h(px(ROW_HEIGHT))
        .flex()
        .items_center()
        .gap(px(ICON_GAP))
        .text_size(px(scaled(14.5)))
        .child(
            div()
                .w(px(ICON_COLUMN))
                .flex_none()
                .flex()
                .justify_center()
                .items_center()
                .child(icon),
        )
}

pub(crate) const ROW_HEIGHT: f32 = 28.;
pub(crate) const ICON_COLUMN: f32 = 16.;
pub(crate) const ICON_GAP: f32 = 10.;
pub(crate) const ICON_SIDE: f32 = 14.;

const ORB_SIDE: f32 = 32.;
fn thinking(seconds: u32, done: bool, color: Rgba) -> impl IntoElement {
    if done {
        status_row(Icon::THOUGHT.render(ICON_SIDE, theme::text_muted()))
            .text_color(theme::text_muted())
            .child(format!("Thought for {seconds}s"))
    } else {
        status_row(orb(Look::Reasoning, ORB_SIDE)).child(shimmer("Thinking", color))
    }
}

fn step_name(target: SharedString) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_color(theme::text_soft())
        .child(target)
}

fn answered(summary: SharedString, answer: Answer) -> AnyElement {
    let icon = match answer {
        Answer::Allow | Answer::AlwaysAllow => Icon::CHECK,
        Answer::Deny => Icon::X,
    };
    status_row(icon.render(12., theme::text_muted()))
        .text_color(theme::text_muted())
        .child(div().flex_none().child(answer.said()))
        .child(step_name(summary).debug_selector(|| "answered".to_owned()))
        .into_any_element()
}

fn ask(
    command: SharedString,
    reason: SharedString,
    answer: Option<Answer>,
    (entry, index): (usize, usize),
    act: &OnAct,
) -> AnyElement {
    if let Some(answer) = answer {
        return answered(command, answer);
    }
    let button = |label: &'static str, answer: Answer, primary: bool| {
        let act = act.clone();
        let id = (
            SharedString::from(format!("answer-{entry}-{index}")),
            answer as usize,
        );
        if primary {
            ui::primary_button(id, label)
        } else {
            ui::wide_button(id, label)
        }
        .on_click(move |_, window, cx| act(entry, Act::Answer(answer), window, cx))
    };
    div()
        .my(px(4.))
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::ink(0.12))
        .bg(theme::card())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.))
                .child(Icon::SHIELD.render(14., theme::text_soft()))
                .child(div().text_color(theme::text()).child("Run this command?"))
                .child(div().text_color(theme::text_muted()).child(reason)),
        )
        .child(
            div()
                .px(px(12.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(theme::well(0.7))
                .font_family(theme::MONO_FONT)
                .text_size(px(12.5))
                .text_color(theme::text())
                .child(format!("$ {command}")),
        )
        .child(
            ui::button_row()
                .child(button("Allow", Answer::Allow, true))
                .child(button(
                    "Always allow in this thread",
                    Answer::AlwaysAllow,
                    false,
                ))
                .child(button("Deny", Answer::Deny, false)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use crate::file_link::ProjectFileLinks;
    use gpui::{Context, Render, TestAppContext};

    use super::*;

    fn narrow(command: &str) -> Turn {
        let mut turn = Turn::live();
        turn.live.parts = vec![ran("c1", command)];
        turn
    }

    fn ran(id: &str, command: &str) -> Part {
        Part::Command {
            id: id.into(),
            command: command.into(),
            purpose: CommandPurpose::Run,
            output: SharedString::default(),
            state: StepState::Done,
        }
    }

    struct TurnView(Turn, f32);

    impl Render for TurnView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let act: OnAct = Rc::new(|_: usize, _: Act, _: &mut Window, _: &mut App| {});
            let style = crate::zed::code_style(theme::Appearance::Dark);
            let scope = Scope {
                style: &style,
                act: &act,
                copied: None,
                code: markdown::InlineCode::Plain,
                text_size: markdown::TEXT_SIZE,
                files: &ProjectFileLinks::nowhere(),
                folder: Path::new(""),
                agent_color: theme::text(),
                selection: None,
            };
            div().w(px(self.1)).child(turn(
                &self.0,
                Position {
                    entry: 0,
                    is_last: true,
                    prompt: Prompt::YourMessage,
                },
                &scope,
            ))
        }
    }

    fn command(done: bool) -> Part {
        Part::Command {
            id: "c1".into(),
            command: "cargo test".into(),
            purpose: CommandPurpose::Run,
            output: SharedString::default(),
            state: if done {
                StepState::Done
            } else {
                StepState::Running
            },
        }
    }

    #[gpui::test]
    fn the_step_going_on_is_one_line_that_opens_and_closes(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut turn = Turn::live();
            turn.live.parts.push(command(false));
            TurnView(turn, 600.)
        });
        assert!(cx.debug_bounds("target-0-0").is_none(), "it is said once");
        let closed = cx.debug_bounds("work-on-now").expect("the command shows");
        assert!(closed.size.height <= px(ROW_HEIGHT), "one quiet line");
        for is_open in [true, false] {
            view.update(cx, |view, cx| {
                view.0.toggle(0);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("close-work").is_some(), is_open);
            assert_eq!(cx.debug_bounds("open-work").is_some(), !is_open);
            assert_eq!(cx.debug_bounds("box-foot").is_some(), is_open);
        }
        view.update(cx, |view, cx| {
            view.0.live.parts = vec![command(true)];
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("work-on-now").is_none());
        assert!(
            cx.debug_bounds("target-0-0").is_some(),
            "the finished command is still on screen"
        );
    }

    #[gpui::test]
    fn a_long_command_stays_on_its_row_and_is_cut_short(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| {
            let command =
                "cargo test -p kratos-app --all-targets -- --nocapture settings_page live_line";
            TurnView(narrow(command), 320.)
        });
        let name = cx.debug_bounds("target-0-0").expect("the command is drawn");
        assert!(
            name.size.height <= px(ROW_HEIGHT),
            "the command takes {:?}, taller than its row",
            name.size.height
        );
        assert!(
            name.right() <= px(320.),
            "the command ends at {:?}",
            name.right()
        );
    }

    #[gpui::test]
    fn older_steps_fold_while_the_agent_works_and_all_of_them_once_it_is_done(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut turn = Turn::live();
            for step in 0..7 {
                let id = format!("c{step}");
                turn.live.parts.push(ran(&id, "cargo test"));
                let facts = StepFacts {
                    reason: format!("Reason {step}").into(),
                    ..StepFacts::default()
                };
                turn.live.steps.insert(id, facts);
            }
            TurnView(turn, 600.)
        });
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            ["call-0-0", "call-0-2", "call-0-3", "call-0-6"]
                .map(|step| cx.debug_bounds(step).is_some())
        };
        assert_eq!(shown(cx), [false, false, true, true]);
        let change = |cx: &mut gpui::VisualTestContext, change: fn(&mut Turn)| {
            view.update(cx, |view, cx| {
                change(&mut view.0);
                cx.notify();
            });
        };
        change(cx, |turn| turn.live.end = Some(End::Done));
        assert_eq!(shown(cx), [false; 4]);
        change(cx, Turn::fold_or_unfold);
        assert_eq!(shown(cx), [true; 4]);
    }

    #[gpui::test]
    fn a_step_opens_to_its_whole_command(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut turn = Turn::live();
            turn.live.parts = vec![command(true)];
            turn.live.end = Some(End::Done);
            turn.fold_or_unfold();
            TurnView(turn, 600.)
        });
        assert!(cx.debug_bounds("opened-0-0").is_none());
        view.update(cx, |view, cx| {
            view.0.toggle(0);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("opened-0-0").is_some());
    }

    #[gpui::test]
    fn a_long_command_starts_where_a_short_one_does(cx: &mut TestAppContext) {
        let mut left = |command: &'static str| {
            let (_, cx) = cx.add_window_view(|_, _| TurnView(narrow(command), 320.));
            let name = cx.debug_bounds("target-0-0");
            name.expect("the command is drawn").left()
        };
        assert_eq!(
            left("ls"),
            left("cargo test -p kratos-app --all-targets -- --nocapture")
        );
    }

    #[test]
    fn step_names_are_in_the_same_font_as_the_words_around_them() {
        assert_eq!(step_name("a.rs".into()).style().text.font_family, None);
    }

    #[test]
    fn worked_time_is_said_in_its_two_largest_units() {
        for (seconds, said) in [
            (0, "Worked for 1s"),
            (12, "Worked for 12s"),
            (60, "Worked for 1m"),
            (95, "Worked for 1m 35s"),
            (7_500, "Worked for 2h 5m"),
        ] {
            assert_eq!(worked_for(Duration::from_secs(seconds)), said);
        }
    }
}
