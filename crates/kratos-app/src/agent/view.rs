use std::time::Duration;

use super::{steps::Stage, *};
use crate::{
    advisor::AdvisorLabel,
    compacted::{LineAt, compacted_line},
    file_icon::FileIcon,
    helper_line::talk_line,
    markdown::without_backticks,
    nearby::{Row, RowId, RowStretch},
    test_runs::TestsAct,
    trouble::trouble_pill,
    viewer::Pictures,
};

pub(crate) type OpenFile = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    OpenLink(FileLink),
    OpenSnippet {
        link: FileLink,
        snippet: SharedString,
    },
    SeePictures(Pictures),
    Toggle(usize),
    Fold,
    Answer(Answer),
    TakeBack(QuestionId),
    OpenPlan,
    OpenHelper(HelperId),
    Copy,
    CopyText {
        key: SharedString,
        text: SharedString,
    },
    Retry,
    Edit,
    Proof(ProofAct),
    Tests(TestsAct),
    Review(ReviewAct),
}

pub(crate) fn copy_key(entry: usize) -> SharedString {
    format!("entry-{entry}").into()
}

pub(crate) type OnAct = Rc<dyn Fn(usize, Act, &mut Window, &mut App)>;

pub(crate) struct Position {
    pub(crate) entry: usize,
    pub(crate) is_last: bool,
    pub(crate) prompt: Prompt,
    pub(crate) status: InChat,
}

#[derive(Clone)]
pub(crate) enum InChat {
    Shown(Option<gpui::Entity<AdvisorLabel>>),
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prompt {
    YourMessage,
    NoMessage,
}

pub(crate) struct Piece<'a> {
    pub(super) id: RowId,
    pub(super) around: (f32, f32),
    pub(super) guess: f32,
    pub(super) draw: Box<dyn FnOnce() -> AnyElement + 'a>,
}

impl Piece<'_> {
    fn row(&self) -> Row {
        let (above, below) = self.around;
        Row {
            id: self.id,
            height: above + self.guess + below,
        }
    }

    fn drawn(self) -> AnyElement {
        let (above, below) = self.around;
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .pt(px(above))
            .pb(px(below))
            .child((self.draw)())
            .into_any_element()
    }
}

pub(crate) struct Planned<'a> {
    entry: usize,
    pieces: Vec<Piece<'a>>,
}

fn turn_group(entry: usize) -> SharedString {
    format!("turn-{entry}").into()
}

impl Planned<'_> {
    pub(crate) fn rows(&self) -> Vec<Row> {
        self.pieces.iter().map(Piece::row).collect()
    }

    pub(crate) fn draw(
        self,
        stretch: RowStretch,
        track: impl Fn(usize, AnyElement) -> AnyElement,
    ) -> AnyElement {
        let skipped = |height: f32| div().flex_none().h(px(height));
        let RowStretch { above, rows, below } = stretch;
        let drawn = self
            .pieces
            .into_iter()
            .enumerate()
            .skip(rows.start)
            .take(rows.len())
            .map(|(at, piece)| track(at, piece.drawn()));
        div()
            .id(("turn", self.entry))
            .group(turn_group(self.entry))
            .flex()
            .flex_col()
            .when(above > 0., |turn| turn.child(skipped(above)))
            .children(drawn)
            .when(below > 0., |turn| turn.child(skipped(below)))
            .into_any_element()
    }
}

pub(crate) fn planned<'a>(
    turn: &'a Turn,
    Position {
        entry,
        is_last,
        prompt,
        status: in_chat,
    }: Position,
    checks: Option<AnyElement>,
    scope: &'a Scope<'a>,
) -> Planned<'a> {
    let (mut shown, status) = turn.progress(scope.thread.folder);
    turn.hold_back_new_words(&mut shown);
    let now = turn.live_step(scope.thread.folder).filter(|_| is_last);
    let stage = Stage::of(now.as_ref());
    let (mut placed, work) = steps::rows(turn, shown, (entry, stage), scope);
    if let (Some(step), InChat::Shown(advisor)) = (now, in_chat) {
        placed.now(work, step, advisor, (turn, entry, scope));
    }
    if let Some(checks) = checks {
        placed.row(RowId::Checks, ROW_HEIGHT, || checks);
    }
    let offered = offered(turn, status, prompt);
    if !offered.is_empty() {
        placed.row(RowId::Actions, ACTION_SIDE, move || {
            actions(entry, &offered, is_last, turn_group(entry), scope).into_any_element()
        });
    }
    Planned {
        entry,
        pieces: placed.pieces,
    }
}

fn is_answered(turn: &Turn, status: Status) -> bool {
    matches!(status, Status::Done | Status::Stopped) && !turn.live.only_compacted()
}

fn offered(turn: &Turn, status: Status, prompt: Prompt) -> Vec<(Icon, Act)> {
    if !is_answered(turn, status) {
        return Vec::new();
    }
    let has_words = status != Status::Stopped || !turn.text().is_empty();
    let copy = has_words.then_some((Icon::COPY, Act::Copy));
    let retry = (prompt == Prompt::YourMessage).then_some((Icon::RETRY, Act::Retry));
    copy.into_iter().chain(retry).collect()
}

pub(crate) fn helpers_side(turn: &Turn, entry: usize, scope: &Scope) -> Vec<AnyElement> {
    let (shown, _) = turn.progress(scope.thread.folder);
    let (mut placed, _) = steps::rows(turn, shown, (entry, Stage::Over), scope);
    placed.work_on_now(turn, entry, scope);
    placed.pieces.into_iter().map(Piece::drawn).collect()
}

pub(super) fn part(
    shown: Shown,
    index: usize,
    turn: &Turn,
    entry: usize,
    scope: &Scope,
) -> AnyElement {
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::TurnPart);
    match shown {
        Shown::Answered { summary, answer } => answered(summary, answer),
        Shown::Decided {
            step,
            question,
            decisions,
            undo,
        } => decided(
            &decisions,
            (question, undo),
            turn.is_step_open(step),
            (entry, step),
            scope.act,
        ),
        Shown::Unanswered => status_row(Icon::X.render(12., theme::text_muted()))
            .text_color(theme::text_muted())
            .child("The question closed without an answer")
            .into_any_element(),
        Shown::Said { part, note } => crate::thread_view::note(&note, (entry, part), index, scope),
        Shown::Plan { plan, stage } => plan_row(&plan, stage, entry, scope),
        shown => can_open(shown, index, turn, entry, scope),
    }
}

fn can_open(shown: Shown, index: usize, turn: &Turn, entry: usize, scope: &Scope) -> AnyElement {
    match shown {
        Shown::Talk { step, talk } => {
            let fold = turn.fold_of(step);
            talk_line(&talk, fold, (entry, index, step), scope)
        }
        Shown::Trouble { step, trouble } => {
            let fold = turn.fold_of(step);
            trouble_pill(&trouble, fold, (entry, index, step), scope).into_any_element()
        }
        Shown::Compacted { step, end } => {
            let fold = Fold::of(turn.is_step_open(step));
            let at = LineAt {
                entry,
                shown: index,
                step,
            };
            compacted_line(&end, fold, at, scope)
        }
        _ => div().into_any_element(),
    }
}

pub(super) fn worked_for(worked: Duration) -> String {
    format!(
        "Worked for {}",
        steps::in_two_units(worked.as_secs().max(1))
    )
}

const TREE_INSET: f32 = ICON_COLUMN / 2. - 0.5;
const BRANCH_REACH: f32 = 22.;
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
        .size(px(ACTION_SIDE))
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
const ACTION_SIDE: f32 = 26.;
pub(crate) const ICON_COLUMN: f32 = 16.;
pub(crate) const ICON_GAP: f32 = 10.;
pub(crate) const ICON_SIDE: f32 = 14.;

fn step_name(target: SharedString) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_color(theme::text_soft())
        .child(target)
}

pub(super) fn thought(took: Duration) -> AnyElement {
    let took = steps::in_two_units(took.as_secs().max(1));
    status_row(Icon::THOUGHT.render(ICON_SIDE, theme::text_muted()))
        .text_color(theme::text_muted())
        .debug_selector(|| "thought".to_owned())
        .child(format!("Thought for {took}"))
        .into_any_element()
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

fn plan_row(plan: &Proposal, stage: PlanStage, entry: usize, scope: &Scope) -> AnyElement {
    let line = plan_line(plan, entry, scope);
    if stage != PlanStage::Started(StartedBy::ThreadPermission) {
        return line;
    }
    let started = status_row(Icon::PLAN.render(12., theme::text_muted()))
        .id(("plan-started", entry))
        .text_color(theme::text_muted())
        .tooltip(ui::hint(
            "This thread's permission lets the agent go ahead without asking you first",
        ))
        .child("Started building the plan");
    div()
        .flex()
        .flex_col()
        .child(line)
        .child(started)
        .into_any_element()
}

fn plan_line(plan: &Proposal, entry: usize, scope: &Scope) -> AnyElement {
    let act = scope.act.clone();
    let explained = plan.size().map_or_else(
        || "Open the plan".into(),
        |size| SharedString::from(format!("Open the plan · {size}")),
    );
    let link = div()
        .id(("plan-link", entry))
        .debug_selector(|| "plan-link".to_owned())
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .tooltip(ui::hint(explained))
        .on_click(move |_, window, cx| act(entry, Act::OpenPlan, window, cx))
        .child(FileIcon::file("plan.md").render(scope.text_size * 0.9))
        .child(
            div()
                .min_w_0()
                .truncate()
                .underline()
                .text_decoration_color(theme::ink(0.3))
                .child(plan.title.clone()),
        );
    div()
        .py(px(4.))
        .flex()
        .text_size(px(scope.text_size))
        .line_height(px(scaled(23.)))
        .child(link)
        .into_any_element()
}

fn one_line(text: &str) -> SharedString {
    text.lines().next().unwrap_or_default().to_owned().into()
}

fn decided(
    decisions: &[Decision],
    (question, undo): (QuestionId, Undo),
    open: bool,
    (entry, step): (usize, usize),
    act: &OnAct,
) -> AnyElement {
    let answers: Vec<SharedString> = decisions
        .iter()
        .filter(|decision| decision.answer != DecidedAnswer::NotKept)
        .map(|decision| without_backticks(&decision.answer.label()))
        .collect();
    let gist = if answers.is_empty() {
        match decisions.len() {
            1 => "1 question".to_owned(),
            count => format!("{count} questions"),
        }
    } else {
        answers.join(", ")
    };
    let chevron = if open {
        Icon::CHEVRON_DOWN
    } else {
        Icon::CHEVRON_RIGHT
    };
    let toggle = act.clone();
    let take_back = act.clone();
    let line = status_row(chevron.render(12., theme::text_muted()))
        .id((SharedString::from(format!("decided-{entry}")), step))
        .debug_selector(|| "decided".to_owned())
        .cursor_pointer()
        .text_color(theme::text_muted())
        .hover(|style| style.text_color(theme::text_soft()))
        .on_click(move |_, window, cx| toggle(entry, Act::Toggle(step), window, cx))
        .child(
            div()
                .flex_none()
                .text_color(theme::text_soft())
                .child("Decided"),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(format!("· {}", one_line(&gist))),
        )
        .when(undo == Undo::Offered, |line| {
            line.child(
                ui::text_button(("undo-answer", entry), "Undo")
                    .debug_selector(|| "undo-answer".to_owned())
                    .h(px(22.))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        take_back(entry, Act::TakeBack(question.clone()), window, cx);
                    }),
            )
        });
    let rows = decisions.iter().map(|decision| {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .text_size(px(13.))
            .line_height(px(19.))
            .child(
                div()
                    .text_color(theme::text_muted())
                    .child(without_backticks(&decision.item.question)),
            )
            .child(without_backticks(&decision.answer.label()))
    });
    div()
        .flex()
        .flex_col()
        .child(line)
        .when(open, |shown| {
            shown.child(
                div()
                    .ml(px(TREE_INSET))
                    .pl(px(BRANCH_REACH))
                    .py(px(4.))
                    .border_l_1()
                    .border_color(theme::rule())
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(rows),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use crate::file_link::ProjectFileLinks;
    use gpui::{Context, Render, TestAppContext, VisualTestContext};

    use super::*;

    fn narrow(command: &str) -> Turn {
        let mut turn = Turn::live();
        turn.live.parts = vec![ran("c1", command)];
        turn.live.end = Some(End::Done);
        turn.fold_or_unfold();
        turn
    }

    fn ran(id: &str, command: &str) -> Part {
        Part::Command {
            id: id.into(),
            command: command.into(),
            purpose: CommandPurpose::Run,
            output: String::new(),
            exit_code: Some(0),
            state: StepState::Done,
        }
    }

    struct TurnView(Turn, f32);

    fn in_scope<T>(look: impl FnOnce(&Scope) -> T) -> T {
        let act: OnAct = Rc::new(|_: usize, _: Act, _: &mut Window, _: &mut App| {});
        let style = crate::code::CodeStyle::kratos(theme::Appearance::Dark);
        look(&Scope {
            style: &style,
            act: &act,
            copied: None,
            code: markdown::InlineCode::Plain,
            text_size: markdown::TEXT_SIZE,
            files: &ProjectFileLinks::nowhere(),
            thread: approval_box::ThreadRules::nowhere(),
            selection: None,
            kept: &markdown::Kept::default(),
            peek: None,
        })
    }

    fn place(prompt: Prompt) -> Position {
        Position {
            entry: 0,
            is_last: true,
            prompt,
            status: InChat::Shown(None),
        }
    }

    impl Render for TurnView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let drawn = in_scope(|scope| {
                planned(&self.0, place(Prompt::YourMessage), None, scope)
                    .draw(RowStretch::whole(), |_, row| row)
            });
            div().w(px(self.1)).child(drawn)
        }
    }

    fn stopped(parts: Vec<Part>) -> Turn {
        let mut turn = Turn::live();
        turn.live.parts = parts;
        turn.live.end = Some(End::Stopped);
        turn.fold_or_unfold();
        turn
    }

    fn reply(text: &str) -> Part {
        Part::Reply {
            id: "r1".into(),
            text: text.into(),
        }
    }

    fn row_ids(turn: &Turn, prompt: Prompt) -> Vec<RowId> {
        in_scope(|scope| {
            let rows = planned(turn, place(prompt), None, scope).rows();
            rows.iter().map(|row| row.id).collect()
        })
    }

    fn offers(turn: &Turn, prompt: Prompt) -> Vec<Act> {
        let offered = offered(turn, turn.status(), prompt);
        offered.into_iter().map(|(_, act)| act).collect()
    }

    fn command(state: StepState, exit_code: Option<i32>) -> Part {
        Part::Command {
            id: "c1".into(),
            command: "cargo test".into(),
            purpose: CommandPurpose::Run,
            output: "test a ... ok".into(),
            exit_code,
            state,
        }
    }

    fn click(name: &'static str, view: &gpui::Entity<TurnView>, cx: &mut VisualTestContext) {
        let act = match name {
            "live-line" | "steps" => Turn::fold_or_unfold,
            _ => |turn: &mut Turn| turn.toggle(0),
        };
        assert!(cx.debug_bounds(name).is_some(), "{name} is drawn");
        view.update(cx, |view, cx| {
            act(&mut view.0);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn all(names: &[&'static str], cx: &mut VisualTestContext) -> Vec<bool> {
        let has = |name: &&'static str| cx.debug_bounds(name).is_some();
        names.iter().map(has).collect()
    }

    #[gpui::test]
    fn the_step_going_on_is_one_line_that_opens_to_its_output(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut turn = Turn::live();
            turn.live.parts.push(command(StepState::Running, None));
            TurnView(turn, 600.)
        });
        assert!(cx.debug_bounds("target-0-0").is_none(), "it is said once");
        let closed = cx.debug_bounds("live-line").expect("the command shows");
        assert!(closed.size.height <= px(ROW_HEIGHT), "one quiet line");
        click("live-line", &view, cx);
        let row = cx.debug_bounds("call-0-0").expect("a row of its own");
        assert!(row.size.height <= px(ROW_HEIGHT), "still one line");
        for is_open in [true, false] {
            click("call-0-0", &view, cx);
            assert_eq!(cx.debug_bounds("output-0-0-0").is_some(), is_open);
        }
        view.update(cx, |view, cx| {
            view.0.live.parts = vec![command(StepState::Done, Some(0))];
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("target-0-0").is_some(),
            "the finished command is still on screen"
        );
    }

    #[gpui::test]
    fn a_command_row_says_its_exit_code_and_a_click_shows_only_its_output(cx: &mut TestAppContext) {
        for (state, code) in [
            (StepState::Done, Some(0)),
            (StepState::Failed, Some(101)),
            (StepState::Done, None),
        ] {
            let (view, cx) = cx.add_window_view(|_, _| {
                let mut turn = Turn::live();
                turn.live.parts = vec![command(state, code)];
                turn.live.end = Some(End::Done);
                turn.fold_or_unfold();
                TurnView(turn, 600.)
            });
            let names = ["exit-0-0", "output-0-0-0"];
            assert_eq!(all(&names, cx), [true, false]);
            let row = cx.debug_bounds("call-0-0").expect("the command");
            click("call-0-0", &view, cx);
            assert_eq!(all(&names, cx), [true, true]);
            assert_eq!(cx.debug_bounds("call-0-0"), Some(row), "no box around it");
            let output = cx.debug_bounds("output-0-0-0").expect("its output");
            assert!(output.top() >= row.bottom() && output.left() > row.left());
            click("call-0-0", &view, cx);
            assert_eq!(all(&names, cx), [true, false]);
        }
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
    fn every_step_is_folded_until_you_open_them_and_then_they_stay_open(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut turn = Turn::live();
            turn.live.parts = (0..7).map(|step| ran(&format!("c{step}"), "ls")).collect();
            TurnView(turn, 600.)
        });
        let steps = ["call-0-0", "call-0-2", "call-0-3", "call-0-6"];
        assert_eq!(all(&steps, cx), [false; 4]);
        click("live-line", &view, cx);
        assert_eq!(all(&steps, cx), [true; 4]);
        view.update(cx, |view, cx| {
            view.0.live.end = Some(End::Done);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(all(&steps, cx), [true; 4], "what you opened stays open");
        click("steps", &view, cx);
        assert_eq!(all(&steps, cx), [false; 4]);
    }

    #[gpui::test]
    fn a_step_opens_to_its_whole_command(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut turn = Turn::live();
            turn.live.parts = vec![command(StepState::Done, Some(0))];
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

    #[gpui::test]
    fn a_plan_is_linked_by_its_own_title(cx: &mut TestAppContext) {
        let mut width = |title: &str| {
            let plan = Part::Plan {
                id: "p".into(),
                plan: Box::new(Proposal::read(format!("# {title}\n\n1. Do it"))),
                stage: PlanStage::Proposed,
            };
            let mut turn = Turn::live();
            turn.live.parts = vec![plan];
            turn.live.end = Some(End::Done);
            let (_, cx) = cx.add_window_view(|_, _| TurnView(turn, 600.));
            cx.debug_bounds("plan-link").expect("a link").size.width
        };
        assert!(width("Keep each pane's width apart") > width("Panes") * 2.);
    }

    #[gpui::test]
    fn a_stopped_turn_without_a_reply_settles_quietly_and_offers_only_retry(
        cx: &mut TestAppContext,
    ) {
        let _clock = crate::motion::hold_clock();
        let turn = stopped(vec![command(StepState::Running, None)]);
        assert_eq!(
            row_ids(&turn, Prompt::YourMessage),
            [RowId::Fold, RowId::Step(0), RowId::Actions]
        );
        assert_eq!(
            row_ids(&turn, Prompt::NoMessage),
            [RowId::Fold, RowId::Step(0)],
            "no empty row of buttons"
        );
        assert_eq!(offers(&turn, Prompt::YourMessage), [Act::Retry]);
        let (shown, _) = turn.progress(std::path::Path::new(""));
        let [Shown::Call(call)] = shown.as_slice() else {
            panic!("only the command shows: {shown:?}");
        };
        assert_eq!(call.tool.verb(call.end), "Did not finish");
        let (_, cx) = cx.add_window_view(|_, _| TurnView(turn, 600.));
        let names = ["call-0-0", "action-0-0", "action-0-1"];
        assert_eq!(all(&names, cx), [true, true, false]);
    }

    #[gpui::test]
    fn a_stopped_turn_with_part_of_a_reply_offers_copy_and_retry(cx: &mut TestAppContext) {
        let _clock = crate::motion::hold_clock();
        let turn = stopped(vec![reply("Half of an ans")]);
        assert_eq!(
            row_ids(&turn, Prompt::YourMessage),
            [RowId::Block(0, 1), RowId::Actions]
        );
        assert_eq!(offers(&turn, Prompt::YourMessage), [Act::Copy, Act::Retry]);
        assert_eq!(offers(&turn, Prompt::NoMessage), [Act::Copy]);
        let (_, cx) = cx.add_window_view(|_, _| TurnView(turn, 600.));
        assert_eq!(all(&["action-0-0", "action-0-1"], cx), [true, true]);
    }

    #[test]
    fn a_stopped_helper_shows_only_its_work() {
        let mut turn = Turn::of_a_helper();
        turn.live.parts = vec![command(StepState::Running, None)];
        turn.live.end = Some(End::Stopped);
        let drawn = in_scope(|scope| helpers_side(&turn, 0, scope).len());
        assert_eq!(drawn, 1);
    }
}
