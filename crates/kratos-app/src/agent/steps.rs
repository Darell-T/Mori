use std::time::Duration;

use super::{
    command_row::{
        CommandRow, Opens, Outcome, line_of_output, newest_lines, output_block, output_lines,
        under_the_row,
    },
    now::{self, Headline, Voice},
    view::Piece,
    *,
};
use crate::{
    advisor::AdvisorLabel, diff, live::StepTime, nearby::RowId, reveal::Fading, test_runs::Counts,
    thinking::PastThought,
};
use gpui::{Entity, Svg};
use kratos_protocol::TodoStatus;

const WORDS: f32 = 14.5;
const BOX_TEXT: f32 = 12.5;
const ROW_GAP: f32 = 6.;
const TEXT_ROOM: f32 = 4.;
const BLOCK_GAP: f32 = 10.;
const GUESSED_PART: f32 = 60.;
const LONG_COMMAND: usize = 70;

struct Line {
    calls: Vec<Call>,
}

impl Line {
    fn first(&self) -> &Call {
        &self.calls[0]
    }

    fn takes(&self, next: &Call) -> bool {
        let first = self.first();
        let is_same_file = first.tool == Tool::Changed
            && next.tool == Tool::Changed
            && self.calls.iter().all(|call| call.target == next.target);
        let is_same_kind = first.facts.reason.is_empty() && first.tool == next.tool;
        first.tool != Tool::Run
            && next.facts.reason.is_empty()
            && next.end == StepEnd::Done
            && self.calls.iter().all(|call| call.end == StepEnd::Done)
            && (is_same_file || is_same_kind)
    }

    fn is_about_one_thing(&self) -> bool {
        let first = self.first();
        self.calls.len() == 1
            || (first.tool.counts_targets()
                && self.calls.iter().all(|call| call.target == first.target))
    }

    fn words(&self) -> Words {
        let first = self.first();
        if !first.facts.reason.is_empty() {
            return Words::Said(first.facts.reason.clone());
        }
        if self.is_about_one_thing() {
            return Words::Plain(first.tool.verb(first.end), first.target.clone());
        }
        Words::Said(capitalized(&counted(self.calls.iter())).into())
    }

    fn icon(&self) -> Svg {
        let first = self.first();
        match first.end {
            StepEnd::Failed | StepEnd::Refused => Icon::X.render(view::ICON_SIDE, theme::coral()),
            StepEnd::Running | StepEnd::CutShort | StepEnd::Done => first
                .tool
                .icon()
                .render(view::ICON_SIDE, theme::text_muted()),
        }
    }

    fn lines_edited(&self) -> Lines {
        let edits = self.calls.iter().filter(|call| call.tool == Tool::Changed);
        edits
            .map(|call| call.lines)
            .reduce(Lines::and)
            .unwrap_or_default()
    }

    fn outcome(&self) -> &'static str {
        let first = self.first();
        let verb_tells = first.facts.reason.is_empty()
            && first.tool.verb(first.end) != first.tool.verb(StepEnd::Done);
        if verb_tells {
            return "";
        }
        match first.end {
            StepEnd::Failed => "failed",
            StepEnd::Refused => "not allowed",
            StepEnd::CutShort => "did not finish",
            StepEnd::Running | StepEnd::Done => "",
        }
    }

    fn details(&self) -> String {
        let first = self.first();
        let what = (self.is_about_one_thing() && !first.facts.reason.is_empty())
            .then(|| first.target.to_string());
        let took: Option<Duration> = self
            .calls
            .iter()
            .map(|call| call.facts.took())
            .sum::<Option<Duration>>();
        let allowed = first.allowed.map(|answer| answer.said().to_lowercase());
        [what, took.map(short_time), allowed]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

enum Words {
    Said(SharedString),
    Plain(&'static str, SharedString),
}

fn short_time(took: Duration) -> String {
    match took.as_secs() {
        0 => "under 1s".to_owned(),
        seconds => in_two_units(seconds),
    }
}

pub(crate) fn in_two_units(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, 0) => format!("{minutes}m"),
        (0, minutes, seconds) => format!("{minutes}m {seconds}s"),
        (hours, minutes, _) => format!("{hours}h {minutes}m"),
    }
}

enum StepRow {
    Line(Line),
    Thought { step: usize, past: PastThought },
}

impl StepRow {
    fn step(&self) -> usize {
        match self {
            Self::Line(line) => line.first().step,
            Self::Thought { step, .. } => *step,
        }
    }

    fn line(&self) -> Option<&Line> {
        match self {
            Self::Line(line) => Some(line),
            Self::Thought { .. } => None,
        }
    }

    fn drawn(&self, turn: &Turn, entry: usize, scope: &Scope) -> Div {
        match self {
            Self::Line(line) => step_line(line, turn, entry, scope),
            Self::Thought { step, past } => past_thought(past, (entry, *step)),
        }
    }
}

fn past_thought(past: &PastThought, (entry, step): (usize, usize)) -> Div {
    let seconds = past.took.as_secs();
    let time = (seconds > 0).then(|| in_two_units(seconds));
    let words = div()
        .min_w_0()
        .truncate()
        .italic()
        .child(past.words.clone());
    now::thought_row(words, time).debug_selector(|| format!("past-thought-{entry}-{step}"))
}

fn joined(steps: impl Iterator<Item = Shown>) -> Vec<StepRow> {
    let mut rows: Vec<StepRow> = Vec::new();
    for shown in steps {
        match (shown, rows.last_mut()) {
            (Shown::Call(call), Some(StepRow::Line(line))) if line.takes(&call) => {
                line.calls.push(call);
            }
            (Shown::Call(call), _) => rows.push(StepRow::Line(Line { calls: vec![call] })),
            (Shown::Thought { step, past }, _) => rows.push(StepRow::Thought { step, past }),
            _ => {}
        }
    }
    rows
}

enum Row {
    Steps(Vec<StepRow>),
    Part(usize, Shown),
}

fn laid_out(shown: Vec<Shown>) -> Vec<Row> {
    let mut rows = Vec::new();
    for (start, mut run) in runs(shown) {
        if run.first().is_some_and(Shown::is_work) {
            rows.push(Row::Steps(joined(run.into_iter())));
        } else if let Some(shown) = run.pop() {
            rows.push(Row::Part(start, shown));
        }
    }
    rows
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Working,
    Over,
}

impl Stage {
    pub(super) fn of(now: Option<&LiveStep>) -> Self {
        now.map_or(Self::Over, |_| Self::Working)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepsShown {
    AsTheyAre,
    UnderAHeading,
    InTheStatus,
}

impl StepsShown {
    fn of(turn: &Turn, stage: Stage) -> Self {
        match (turn.steps, stage) {
            (StepsFold::AlwaysOpen, _) => Self::AsTheyAre,
            (StepsFold::Folded | StepsFold::Open, Stage::Over) => Self::UnderAHeading,
            (StepsFold::Folded | StepsFold::Open, Stage::Working) => Self::InTheStatus,
        }
    }
}

#[derive(Default)]
pub(super) struct WorkSoFar {
    steps: Vec<StepRow>,
    thought: Option<Duration>,
}

pub(super) fn rows<'a>(
    turn: &'a Turn,
    shown: Vec<Shown>,
    (entry, stage): (usize, Stage),
    scope: &'a Scope<'a>,
) -> (Placed<'a>, WorkSoFar) {
    let laid_out = laid_out(shown);
    let shows = StepsShown::of(turn, stage);
    let mut placed = Placed {
        newest: newest_words(turn, &laid_out),
        ..Placed::default()
    };
    let mut work = WorkSoFar {
        steps: Vec::new(),
        thought: turn.long_thought(),
    };
    let mut heading = heading_over(&laid_out, turn, shows);
    let has_steps =
        every_step(&laid_out).next().is_some() || turn.running_call(scope.thread.folder).is_some();
    let is_thought_inside = has_steps && shows != StepsShown::AsTheyAre;
    let at = (turn, entry, scope);
    for row in laid_out {
        match row {
            Row::Part(index, shown) => {
                if !is_thought_inside && is_from_the_agent(&shown) {
                    placed.thought(work.thought.take());
                }
                placed.part(shown, index, at);
            }
            Row::Steps(steps) if shows == StepsShown::InTheStatus => work.steps.extend(steps),
            Row::Steps(steps) => {
                placed.heading(heading.take(), at);
                placed.open_steps(steps, &mut work, at);
            }
        }
    }
    (placed, work)
}

fn heading_over(rows: &[Row], turn: &Turn, shows: StepsShown) -> Option<Div> {
    let every: Vec<&StepRow> = every_step(rows).collect();
    let is_needed = shows == StepsShown::UnderAHeading && !every.is_empty();
    is_needed.then(|| finished_heading(turn, &every))
}

fn every_step(rows: &[Row]) -> impl Iterator<Item = &StepRow> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Steps(steps) => Some(steps),
            Row::Part(..) => None,
        })
        .flatten()
}

fn is_from_the_agent(shown: &Shown) -> bool {
    matches!(shown, Shown::Text(_) | Shown::Plan { .. })
}

fn newest_words(turn: &Turn, laid_out: &[Row]) -> Option<Newest> {
    let fading = turn.live.fading()?;
    let part = laid_out.iter().rev().find_map(|row| match row {
        Row::Part(index, Shown::Text(_)) => Some(*index),
        Row::Part(..) | Row::Steps(_) => None,
    })?;
    Some(Newest {
        part,
        fading: Rc::new(fading),
    })
}

fn is_a_line(shown: &Shown) -> bool {
    matches!(shown, Shown::Talk { talk, .. } if !talk.kind.is_a_bubble())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Last {
    #[default]
    Nothing,
    Line,
    Row,
}

struct Newest {
    part: usize,
    fading: Rc<Fading>,
}

#[derive(Default)]
pub(super) struct Placed<'a> {
    pub(super) pieces: Vec<Piece<'a>>,
    last: Last,
    newest: Option<Newest>,
}

struct Inside {
    work: WorkSoFar,
    now: Option<Headline>,
}

impl Inside {
    fn of(turn: &Turn, step: &LiveStep, mut work: WorkSoFar, folder: &Path) -> Self {
        let running = turn.running_call(folder);
        let is_said = running.is_none() && step.pace == Pace::Working && !step.words.is_empty();
        let running = running.map(|call| StepRow::Line(Line { calls: vec![call] }));
        work.steps.extend(running);
        let says = is_said.then(|| Headline {
            words: step.words.clone(),
            voice: Voice::Plain,
        });
        Self {
            work,
            now: turn.thought_now().or(says),
        }
    }

    fn is_empty(&self) -> bool {
        self.work.steps.is_empty() && self.now.is_none()
    }

    fn of_the_plan_step(mut self, turn: &Turn) -> Self {
        let from = turn.live.plan_step_from;
        self.work.steps.retain(|row| row.step() >= from);
        self.work.thought = None;
        self
    }
}

fn step_with_the_work(todos: &[Todo]) -> Option<usize> {
    let current = todos
        .iter()
        .position(|todo| todo.status == TodoStatus::InProgress);
    current.or_else(|| {
        todos
            .iter()
            .rposition(|todo| todo.status == TodoStatus::Completed)
    })
}

type At<'a> = (&'a Turn, usize, &'a Scope<'a>);

impl<'a> Placed<'a> {
    fn heading(&mut self, heading: Option<Div>, at: At<'a>) {
        let (turn, entry, scope) = at;
        if let Some(heading) = heading {
            self.row(RowId::Fold, view::ROW_HEIGHT, move || {
                fold_row(heading, turn, entry, scope)
            });
        }
    }

    fn open_steps(&mut self, steps: Vec<StepRow>, work: &mut WorkSoFar, at: At<'a>) {
        if at.0.steps_are_open() {
            self.thought(work.thought.take());
            self.steps(steps, at);
        }
    }

    fn steps(&mut self, steps: Vec<StepRow>, at: At<'a>) {
        let (turn, entry, scope) = at;
        for (order, step) in steps.into_iter().enumerate() {
            self.line(RowId::Step(step.step()), move || {
                appearing(step.drawn(turn, entry, scope), (entry, step.step()), order)
            });
        }
    }

    pub(super) fn work_on_now(&mut self, turn: &'a Turn, entry: usize, scope: &'a Scope<'a>) {
        let Some(call) = turn.running_call(scope.thread.folder) else {
            return;
        };
        let id = RowId::Step(call.step);
        let line = Line { calls: vec![call] };
        self.row(id, view::ROW_HEIGHT, move || {
            step_line(&line, turn, entry, scope)
                .debug_selector(|| "work-on-now".to_owned())
                .into_any_element()
        });
    }

    pub(super) fn now(
        &mut self,
        work: WorkSoFar,
        step: LiveStep,
        advisor: Option<Entity<AdvisorLabel>>,
        at: At<'a>,
    ) {
        let (turn, entry, scope) = at;
        let inside = Inside::of(turn, &step, work, scope.thread.folder);
        let todos = step.todos.clone();
        let opens = !todos.is_empty() || !inside.is_empty();
        self.row(RowId::Now, view::ROW_HEIGHT, move || {
            now::header(turn, &step, opens, (entry, advisor), scope)
        });
        if !opens || !turn.steps_are_open() {
            return;
        }
        if todos.is_empty() {
            self.nested(inside, at);
            return;
        }
        let mut inside = Some(inside.of_the_plan_step(turn));
        let holder = step_with_the_work(&todos);
        if holder.is_none() {
            self.nested_once(&mut inside, at);
        }
        for (index, todo) in todos.iter().cloned().enumerate() {
            self.line(RowId::Todo(index), move || {
                now::plan_step(&todo, entry, index)
            });
            if holder == Some(index) {
                self.nested_once(&mut inside, at);
            }
        }
    }

    fn nested_once(&mut self, inside: &mut Option<Inside>, at: At<'a>) {
        if let Some(inside) = inside.take() {
            self.nested(inside, at);
        }
    }

    fn nested(&mut self, inside: Inside, at: At<'a>) {
        let (turn, entry, scope) = at;
        let indented = || div().w_full().pl(px(now::NESTED));
        if let Some(took) = inside.work.thought {
            self.line(RowId::Thought, move || {
                indented().child(view::thought(took)).into_any_element()
            });
        }
        for step in inside.work.steps {
            self.line(RowId::Step(step.step()), move || {
                let row = indented().child(step.drawn(turn, entry, scope));
                appearing(row, (entry, step.step()), 0)
            });
        }
        if let Some(headline) = inside.now {
            let since = match headline.voice {
                Voice::Plain => None,
                Voice::Thinking | Voice::NamedThought => turn.live.thinking.since(),
            };
            self.line(RowId::Thinking, move || {
                indented()
                    .child(now::thinking_now(headline, since))
                    .into_any_element()
            });
        }
    }

    fn thought(&mut self, took: Option<Duration>) {
        if let Some(took) = took {
            self.row(RowId::Thought, view::ROW_HEIGHT, move || {
                view::thought(took)
            });
        }
    }

    fn part(&mut self, shown: Shown, index: usize, at: At<'a>) {
        let (turn, entry, scope) = at;
        if let Shown::Text(text) = &shown {
            self.text(text, index, at);
            return;
        }
        let is_line = is_a_line(&shown);
        let draw = move || view::part(shown, index, turn, entry, scope);
        if is_line {
            self.line(RowId::Part(index), draw);
        } else {
            self.row(RowId::Part(index), GUESSED_PART, draw);
        }
    }

    fn text(&mut self, text: &str, index: usize, at: At<'a>) {
        let (_, entry, scope) = at;
        let at = (entry, index);
        let newest = self.newest.as_ref().filter(|newest| newest.part == index);
        let fading = newest.map(|newest| newest.fading.clone());
        let doc = scope.kept.reply(at, text);
        for block in 0..doc.len() {
            let above = match block {
                0 => self.gap_before(Last::Row) + TEXT_ROOM,
                _ => BLOCK_GAP,
            };
            let below = if block + 1 == doc.len() {
                TEXT_ROOM
            } else {
                0.
            };
            let doc = doc.clone();
            let fading = fading.clone();
            self.pieces.push(Piece {
                id: RowId::Block(at.1, doc.first_id(block)),
                around: (above, below),
                guess: doc.guessed_height(block, scope),
                draw: Box::new(move || doc.draw(block, at, scope, fading.as_deref())),
            });
        }
    }

    fn gap_before(&mut self, next: Last) -> f32 {
        match (std::mem::replace(&mut self.last, next), next) {
            (Last::Nothing, _) | (Last::Line, Last::Line) => 0.,
            _ => ROW_GAP,
        }
    }

    pub(super) fn row(&mut self, id: RowId, guess: f32, draw: impl FnOnce() -> AnyElement + 'a) {
        self.put(id, Last::Row, guess, draw);
    }

    fn line(&mut self, id: RowId, draw: impl FnOnce() -> AnyElement + 'a) {
        self.put(id, Last::Line, view::ROW_HEIGHT, draw);
    }

    fn put(&mut self, id: RowId, kind: Last, guess: f32, draw: impl FnOnce() -> AnyElement + 'a) {
        let above = self.gap_before(kind);
        self.pieces.push(Piece {
            id,
            around: (above, 0.),
            guess,
            draw: Box::new(draw),
        });
    }
}

fn appearing(row: Div, (entry, step): (usize, usize), order: usize) -> AnyElement {
    let id = (SharedString::from(format!("step-{entry}")), step);
    motion::rise_in(row.relative(), id, order).into_any_element()
}

fn finished_heading(turn: &Turn, steps: &[&StepRow]) -> Div {
    let calls = || {
        let lines = steps.iter().filter_map(|step| step.line());
        lines.flat_map(|line| &line.calls)
    };
    let words = match turn.live.clock.worked() {
        Some(worked) => view::worked_for(worked),
        None => match (counted(calls()), calls().count()) {
            (detail, _) if !detail.is_empty() => capitalized(&detail),
            (_, 0) => "Thought".to_owned(),
            (_, 1) => "1 step".to_owned(),
            (_, count) => format!("{count} steps"),
        },
    };
    let edited = calls()
        .filter(|call| call.tool == Tool::Changed && call.end == StepEnd::Done)
        .map(|call| call.lines)
        .reduce(Lines::and);
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(words)
        .children(edited.and_then(lines_changed))
}

fn fold_row(heading: Div, turn: &Turn, entry: usize, scope: &Scope) -> AnyElement {
    let act = scope.act.clone();
    let is_open = turn.steps_are_open();
    let to = if is_open { 0.25 } else { 0. };
    div()
        .id(("steps", entry))
        .debug_selector(|| "steps".to_owned())
        .tab_index(0)
        .self_start()
        .h(px(view::ROW_HEIGHT))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(6.))
        .text_size(px(scaled(WORDS)))
        .text_color(theme::text_muted())
        .cursor_pointer()
        .hover(|style| style.text_color(theme::text()))
        .on_click(move |_, window, cx| act(entry, Act::Fold, window, cx))
        .child(heading)
        .child(
            Icon::CHEVRON_RIGHT
                .render(12., theme::text_muted())
                .with_animation(
                    SharedString::from(format!("steps-turn-{entry}-{is_open}")),
                    motion::appear(motion::QUICK_DURATION),
                    move |chevron, turned| {
                        chevron.with_transformation(Transformation::rotate(percentage(to * turned)))
                    },
                ),
        )
        .into_any_element()
}

pub(crate) fn lines_changed(lines: Lines) -> Option<Div> {
    match lines {
        Lines::Counted { added, removed } if added + removed > 0 => {
            Some(diff::line_counts(added, removed))
        }
        Lines::Counted { .. } | Lines::Unknown => None,
    }
}

fn step_line(line: &Line, turn: &Turn, entry: usize, scope: &Scope) -> Div {
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::TurnPart);
    if line.first().tool == Tool::Run {
        return command_line(line.first(), turn, entry, scope);
    }
    let step = line.first().step;
    let works = works_of(line, turn, scope);
    let can_open = works.len() > 1 || works.iter().any(|work| work.body != Body::Nothing);
    let is_open = can_open && turn.is_step_open(step);
    let outcome = line.outcome();
    let details = line.details();
    let group = SharedString::from(format!("step-{entry}-{step}"));
    let toggle = scope.act.clone();
    let row = view::status_row(line.icon())
        .id((SharedString::from(format!("call-{entry}")), step))
        .debug_selector(|| format!("call-{entry}-{step}"))
        .group(group.clone())
        .text_color(theme::text_muted())
        .hover(|style| style.text_color(theme::text()))
        .child(step_words(line, entry, scope.act))
        .children(lines_changed(line.lines_edited()))
        .when(!outcome.is_empty(), |row| {
            row.child(div().flex_none().text_color(theme::coral()).child(outcome))
        })
        .when(!details.is_empty(), |row| {
            row.child(
                div()
                    .debug_selector(|| format!("details-{entry}-{step}"))
                    .flex_1()
                    .min_w(px(60.))
                    .truncate()
                    .text_size(px(scaled(BOX_TEXT)))
                    .text_color(theme::text_muted())
                    .when(!is_open, |details| {
                        details
                            .invisible()
                            .group_hover(group, |style| style.visible())
                    })
                    .child(details),
            )
        })
        .when(can_open, |row| {
            row.tab_index(0)
                .rounded(px(6.))
                .cursor_pointer()
                .on_click(move |_, window, cx| toggle(entry, Act::Toggle(step), window, cx))
        });
    let is_named = works.len() > 1 || line.first().tool != Tool::Changed;
    let opened = is_open.then(|| {
        let is_running = line.first().end == StepEnd::Running;
        opened_step((entry, step)).children(works.iter().enumerate().flat_map(|(at, work)| {
            let id = format!("output-{entry}-{step}-{at}");
            let name = is_named.then(|| work_name(work, scope).into_any_element());
            name.into_iter()
                .chain(work_block(&work.body, is_running, id, scope))
        }))
    });
    div().w_full().flex().flex_col().child(row).children(opened)
}

fn opened_step((entry, step): (usize, usize)) -> Div {
    under_the_row().debug_selector(|| format!("opened-{entry}-{step}"))
}

fn outcome_of(call: &Call, turn: &Turn) -> Outcome {
    match (call.end, &turn.live.parts[call.step]) {
        (StepEnd::Refused, _) => Outcome::NotAllowed,
        (StepEnd::CutShort, _) => Outcome::CutShort,
        (StepEnd::Running, part) => part
            .step_id()
            .and_then(|id| turn.live.tests_of(id))
            .map(Counts::of)
            .filter(|counts| counts.passed_words().is_some())
            .map_or(Outcome::Unknown, Outcome::Tests),
        (
            StepEnd::Done,
            Part::Command {
                exit_code: Some(code),
                ..
            },
        ) => Outcome::Exited(*code),
        (
            StepEnd::Failed,
            Part::Command {
                exit_code: Some(code @ (..=-1 | 1..)),
                ..
            },
        ) => Outcome::Exited(*code),
        (StepEnd::Done, Part::Command { .. }) => Outcome::Worked,
        (StepEnd::Failed, _) => Outcome::Failed,
        (StepEnd::Done, _) => Outcome::Unknown,
    }
}

fn time_of(call: &Call) -> StepTime {
    match call.facts.time {
        StepTime::Since(_) if call.end != StepEnd::Running => StepTime::Unknown,
        time => time,
    }
}

fn why_it_ran(call: &Call) -> SharedString {
    let allowed = call.allowed.map(Answer::said).unwrap_or_default();
    [call.facts.reason.as_ref(), allowed]
        .into_iter()
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
        .into()
}

fn command_line(call: &Call, turn: &Turn, entry: usize, scope: &Scope) -> Div {
    let step = call.step;
    let part = &turn.live.parts[step];
    let opens = match part {
        Part::Command { .. } => Opens::By(turn.fold_of(step)),
        _ => Opens::Never,
    };
    let row = CommandRow {
        command: call.target.clone(),
        name: format!("{entry}-{step}").into(),
        outcome: outcome_of(call, turn),
        time: time_of(call),
        opens,
    };
    let why = why_it_ran(call);
    let toggle = scope.act.clone();
    let row = div()
        .id((SharedString::from(format!("call-{entry}")), step))
        .debug_selector(|| format!("call-{entry}-{step}"))
        .w_full()
        .rounded(px(6.))
        .text_color(theme::text_soft())
        .hover(|style| style.text_color(theme::text()))
        .when(!why.is_empty(), |row| row.tooltip(ui::hint(why)))
        .when(opens != Opens::Never, |row| {
            row.tab_index(0)
                .cursor_pointer()
                .on_click(move |_, window, cx| toggle(entry, Act::Toggle(step), window, cx))
        })
        .child(row.drawn());
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(row)
        .when(opens == Opens::By(Fold::Open), |line| {
            line.child(opened_step((entry, step)).child(command_output(
                call,
                turn,
                (entry, step),
                scope,
            )))
        })
}

fn command_output(
    call: &Call,
    turn: &Turn,
    (entry, step): (usize, usize),
    scope: &Scope,
) -> AnyElement {
    let part = &turn.live.parts[step];
    let is_running = call.end == StepEnd::Running;
    let (command, output) = match part {
        Part::Command {
            command, output, ..
        } => (as_shown::command(command), output.as_str()),
        _ => (call.target.clone(), ""),
    };
    let is_cut = command.lines().count() > 1 || command.chars().count() > LONG_COMMAND;
    theme::on_card(|| {
        let mut lines: Vec<Div> = Vec::new();
        if is_cut {
            lines.push(
                div()
                    .w_full()
                    .pb(px(6.))
                    .text_color(scope.style.plain)
                    .child(scope.style.command(command)),
            );
        }
        let counter = part.step_id().and_then(|id| turn.live.tests_of(id));
        if let Some(counter) = counter.filter(|_| is_running) {
            lines.extend(names_failed(counter.failed_tests()));
        }
        lines.extend(shown_output(output, is_running));
        output_block(format!("output-{entry}-{step}-0"), scope.style, lines)
    })
}

fn names_failed(names: &[String]) -> Option<Div> {
    (!names.is_empty()).then(|| {
        div()
            .debug_selector(|| "names-failed-so-far".to_owned())
            .pb(px(6.))
            .text_color(theme::coral())
            .children(names.iter().cloned().map(line_of_output))
    })
}

fn shown_output(output: &str, is_running: bool) -> Vec<Div> {
    if is_running {
        output_lines(&newest_lines(output), "No output yet")
    } else {
        output_lines(output.trim_end(), "No output")
    }
}

fn step_words(line: &Line, entry: usize, act: &OnAct) -> Div {
    let words = div().min_w_0().flex().gap(px(4.));
    match line.words() {
        Words::Said(said) => words.child(
            div()
                .debug_selector(|| format!("said-{entry}-{}", line.first().step))
                .min_w_0()
                .truncate()
                .child(said),
        ),
        Words::Plain(verb, target) => words
            .child(div().flex_none().child(verb))
            .child(target_name(line.first(), target, entry, act)),
    }
}

fn target_name(call: &Call, target: SharedString, entry: usize, act: &OnAct) -> impl IntoElement {
    let step = call.step;
    let act = act.clone();
    div()
        .id((SharedString::from(format!("target-{entry}")), step))
        .debug_selector(|| format!("target-{entry}-{step}"))
        .min_w_0()
        .truncate()
        .child(target.clone())
        .when(call.tool == Tool::Read, |name| {
            name.cursor_pointer()
                .hover(|style| style.text_color(theme::text()).underline())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let link = FileLink {
                        path: target.clone(),
                        lines: None,
                    };
                    act(entry, Act::OpenLink(link), window, cx);
                })
        })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Body<'a> {
    Nothing,
    Output(&'a str),
    Diff(&'a str),
}

struct Work<'a> {
    what: SharedString,
    body: Body<'a>,
}

fn works_of<'a>(line: &Line, turn: &'a Turn, scope: &Scope) -> Vec<Work<'a>> {
    line.calls
        .iter()
        .filter_map(|call| work_of(&turn.live.parts[call.step], scope.thread.folder))
        .collect()
}

fn work_of<'a>(part: &'a Part, folder: &Path) -> Option<Work<'a>> {
    let Step { target, .. } = step_of(part, folder)?;
    let (what, body) = match part {
        Part::Command {
            command, output, ..
        } => (as_shown::command(command), Body::Output(output.trim_end())),
        Part::Changes { edits, .. } if !edits.diff.is_empty() => (target, Body::Diff(&edits.diff)),
        _ => (target, Body::Nothing),
    };
    Some(Work { what, body })
}

fn work_name(work: &Work<'_>, scope: &Scope) -> Div {
    let words = match work.body {
        Body::Output(_) => scope.style.command(work.what.clone()).into_any_element(),
        Body::Nothing | Body::Diff(_) => work.what.clone().into_any_element(),
    };
    div()
        .min_w_0()
        .line_clamp(6)
        .font_family(theme::MONO_FONT)
        .text_size(px(scaled(BOX_TEXT)))
        .text_color(theme::text_soft())
        .child(words)
}

fn work_block(body: &Body<'_>, is_running: bool, id: String, scope: &Scope) -> Option<AnyElement> {
    theme::on_card(|| {
        let lines = match body {
            Body::Nothing => return None,
            Body::Output(output) => shown_output(output, is_running),
            Body::Diff(diff) => diff.lines().map(diff_line).collect(),
        };
        Some(output_block(id, scope.style, lines))
    })
}

fn diff_line(text: &str) -> Div {
    let color = match text.as_bytes().first() {
        Some(b'+') => theme::green(),
        Some(b'-') => theme::coral(),
        _ => theme::text_muted(),
    };
    line_of_output(text.to_owned()).text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: Tool, target: &'static str, reason: &'static str) -> Call {
        Call {
            step: 0,
            tool,
            target: target.into(),
            end: StepEnd::Done,
            allowed: None,
            facts: StepFacts {
                reason: reason.into(),
                ..StepFacts::default()
            },
            lines: Lines::Unknown,
        }
    }

    fn lines_of(calls: Vec<Call>) -> Vec<Line> {
        joined(calls.into_iter().map(Shown::Call))
            .into_iter()
            .filter_map(|step| match step {
                StepRow::Line(line) => Some(line),
                StepRow::Thought { .. } => None,
            })
            .collect()
    }

    fn said(calls: Vec<Call>) -> Vec<String> {
        lines_of(calls)
            .iter()
            .map(|line| match line.words() {
                Words::Said(said) => said.to_string(),
                Words::Plain(verb, target) => format!("{verb} {target}"),
            })
            .collect()
    }

    #[test]
    fn a_step_says_why_when_the_agent_did_and_what_when_it_did_not() {
        let calls = vec![
            call(Tool::Run, "cargo test", "Check that it works"),
            call(Tool::Changed, "src/sidebar.rs", ""),
        ];
        assert_eq!(
            said(calls),
            ["Check that it works", "Edited src/sidebar.rs"]
        );
    }

    #[test]
    fn steps_of_one_kind_in_a_row_join_up_only_without_a_reason() {
        let calls = vec![
            call(Tool::Read, "a.rs", ""),
            call(Tool::Read, "b.rs", ""),
            call(Tool::Read, "c.rs", ""),
            call(Tool::Run, "ls", "See what is there"),
            call(Tool::Run, "cargo test", "Check that it works"),
        ];
        assert_eq!(
            said(calls),
            ["Read 3 files", "See what is there", "Check that it works"]
        );
    }

    #[test]
    fn edits_in_a_row_to_one_file_are_one_line_with_all_their_lines() {
        let edit = |file, reason, added| Call {
            lines: Lines::Counted { added, removed: 1 },
            ..call(Tool::Changed, file, reason)
        };
        let calls = vec![
            edit("a.rs", "Keep the width", 2),
            edit("a.rs", "", 3),
            edit("b.rs", "", 4),
        ];
        let lines = lines_of(calls);
        assert_eq!(lines.len(), 2);
        let first = lines[0].calls.iter().map(|call| call.lines);
        assert_eq!(
            first.reduce(Lines::and),
            Some(Lines::Counted {
                added: 5,
                removed: 2
            })
        );
    }

    #[test]
    fn a_step_that_did_not_work_never_joins_the_ones_that_did() {
        let failed = Call {
            end: StepEnd::Failed,
            ..call(Tool::Read, "gone.rs", "Look for it")
        };
        let lines = lines_of(vec![
            call(Tool::Read, "a.rs", ""),
            failed,
            call(Tool::Read, "b.rs", ""),
        ]);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].outcome(), "failed");
        assert_eq!(lines[0].outcome(), "");
    }

    #[test]
    fn a_line_says_how_a_step_ended_only_when_its_words_do_not() {
        let said = |tool, reason, end| {
            let ended = Call {
                end,
                ..call(tool, "a.rs", reason)
            };
            Line { calls: vec![ended] }.outcome()
        };
        assert_eq!(said(Tool::Read, "", StepEnd::Failed), "");
        assert_eq!(said(Tool::Run, "", StepEnd::Failed), "failed");
        assert_eq!(said(Tool::Run, "", StepEnd::Refused), "");
        assert_eq!(said(Tool::Run, "Try it", StepEnd::Refused), "not allowed");
        assert_eq!(
            said(Tool::Read, "Look", StepEnd::CutShort),
            "did not finish"
        );
        assert_eq!(said(Tool::Read, "Look", StepEnd::Done), "");
    }

    #[test]
    fn every_command_keeps_a_line_of_its_own() {
        let calls = vec![call(Tool::Run, "ls", ""), call(Tool::Run, "pwd", "")];
        assert_eq!(said(calls), ["Ran ls", "Ran pwd"]);
    }

    #[test]
    fn the_work_goes_under_the_step_of_the_plan_it_belongs_to() {
        let plan = |statuses: &[TodoStatus]| {
            let todos: Vec<Todo> = statuses
                .iter()
                .map(|&status| Todo {
                    text: "Step".into(),
                    status,
                })
                .collect();
            step_with_the_work(&todos)
        };
        use TodoStatus::{Completed, InProgress, Pending};
        assert_eq!(plan(&[Completed, InProgress, Pending]), Some(1));
        assert_eq!(plan(&[Completed, Completed, Pending]), Some(1));
        assert_eq!(plan(&[Pending, Pending]), None);
    }

    #[test]
    fn hovering_tells_what_it_was_and_how_long_it_took() {
        let mut explained = call(Tool::Page, "docs.rs", "Check that it works");
        explained.facts.time = crate::live::StepTime::Took(Duration::from_secs(72));
        let details = |call: Call| Line { calls: vec![call] }.details();
        assert_eq!(details(explained), "docs.rs, 1m 12s");
        assert_eq!(details(call(Tool::Read, "a.rs", "")), "");
    }
}
