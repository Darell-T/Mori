use std::time::Duration;

use super::{view::Piece, *};
use crate::{code::CodeStyle, diff, nearby::RowId, reveal::Fading};
use gpui::{ClickEvent, Svg};

const KEPT: usize = 4;
const FEWEST_FOLDED: usize = 2;
const WORDS: f32 = 14.5;
const BOX_TEXT: f32 = 12.5;
const LIVE_LINES: usize = 10;
const ROW_GAP: f32 = 6.;
const TEXT_ROOM: f32 = 4.;
const BLOCK_GAP: f32 = 10.;
const GUESSED_PART: f32 = 60.;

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
        next.facts.reason.is_empty()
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

    fn outcome(&self, shows: LineShows) -> &'static str {
        let first = self.first();
        let verb_tells = first.facts.reason.is_empty()
            && first.tool.verb(first.end) != first.tool.verb(StepEnd::Done);
        if shows == LineShows::ItsCommands || verb_tells {
            return "";
        }
        match first.end {
            StepEnd::Failed => "failed",
            StepEnd::Refused => "not allowed",
            StepEnd::CutShort => "did not finish",
            StepEnd::Running | StepEnd::Done => "",
        }
    }

    fn details(&self, shows: LineShows) -> String {
        let first = self.first();
        let what = (shows == LineShows::OnlyItself
            && self.is_about_one_thing()
            && !first.facts.reason.is_empty())
        .then(|| first.target.to_string());
        let took: Option<Duration> = self
            .calls
            .iter()
            .map(|call| call.facts.took())
            .sum::<Option<Duration>>()
            .filter(|_| shows != LineShows::ItsCommands);
        let allowed = first.allowed.map(|answer| answer.said().to_lowercase());
        [what, took.map(short_time), allowed]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineShows {
    OnlyItself,
    ItsFiles,
    ItsCommands,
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

fn joined(calls: impl Iterator<Item = Call>) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for call in calls {
        match lines.last_mut() {
            Some(line) if line.takes(&call) => line.calls.push(call),
            _ => lines.push(Line { calls: vec![call] }),
        }
    }
    lines
}

enum Row {
    Steps(Vec<Line>),
    Part(usize, Shown),
}

impl Row {
    fn is_from_the_agent(&self) -> bool {
        matches!(
            self,
            Self::Steps(_) | Self::Part(_, Shown::Text(_) | Shown::Plan { .. })
        )
    }
}

fn laid_out(shown: Vec<Shown>) -> Vec<Row> {
    let mut rows = Vec::new();
    for (start, run) in runs(shown) {
        let (calls, others): (Vec<_>, Vec<_>) = run
            .into_iter()
            .enumerate()
            .partition(|(_, step)| matches!(step, Shown::Call(_)));
        rows.extend(
            others
                .into_iter()
                .filter(|(_, step)| !matches!(step, Shown::Thinking { .. }))
                .map(|(offset, step)| Row::Part(start + offset, step)),
        );
        let lines = joined(calls.into_iter().filter_map(|(_, step)| match step {
            Shown::Call(call) => Some(call),
            _ => None,
        }));
        if !lines.is_empty() {
            rows.push(Row::Steps(lines));
        }
    }
    rows
}

fn folded_away(lines: usize, is_over: bool) -> usize {
    match lines.saturating_sub(KEPT) {
        _ if is_over => lines,
        older if older >= FEWEST_FOLDED => older,
        _ => 0,
    }
}

struct Folding {
    away: usize,
    heading: Option<Div>,
}

impl Folding {
    fn of(turn: &Turn, laid_out: &[Row]) -> Self {
        let every: Vec<&Line> = laid_out
            .iter()
            .filter_map(|row| match row {
                Row::Steps(lines) => Some(lines),
                Row::Part(..) => None,
            })
            .flatten()
            .collect();
        let away = match turn.steps {
            StepsFold::AlwaysOpen => 0,
            StepsFold::Folded | StepsFold::Open => folded_away(every.len(), is_over(turn)),
        };
        let heading = (away > 0).then(|| {
            if is_over(turn) {
                finished_heading(turn, &every)
            } else {
                earlier_heading(turn, &every[..away])
            }
        });
        Self { away, heading }
    }

    fn hidden_after(&self, before: usize, turn: &Turn) -> usize {
        match turn.steps_are_open() {
            true => 0,
            false => self.away.saturating_sub(before),
        }
    }
}

fn is_over(turn: &Turn) -> bool {
    matches!(turn.status(), Status::Done | Status::Stopped)
}

pub(super) fn rows<'a>(
    turn: &'a Turn,
    shown: Vec<Shown>,
    entry: usize,
    scope: &'a Scope<'a>,
) -> Placed<'a> {
    let laid_out = laid_out(shown);
    let mut folding = Folding::of(turn, &laid_out);
    let mut before = 0;
    let mut placed = Placed {
        newest: newest_words(turn, &laid_out),
        ..Placed::default()
    };
    let mut thought = turn.live.thinking.thought.worth_a_line();
    let is_over = is_over(turn);
    let has_thought_in_fold = is_over && folding.heading.is_some();
    let at = (turn, entry, scope);
    for row in laid_out {
        if !has_thought_in_fold && row.is_from_the_agent() {
            placed.thought(thought.take(), at);
        }
        match row {
            Row::Part(index, shown) => placed.part(shown, index, at),
            Row::Steps(lines) => {
                if let Some(heading) = folding.heading.take() {
                    placed.row(RowId::Fold, view::ROW_HEIGHT, move || {
                        fold_row(heading, turn, entry, scope)
                    });
                }
                let hidden = folding.hidden_after(before, turn);
                if hidden == 0 {
                    placed.thought(thought.take(), at);
                }
                before += lines.len();
                placed.steps(lines, hidden, at);
            }
        }
    }
    placed.thought(thought.filter(|_| !is_over), at);
    placed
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

impl<'a> Placed<'a> {
    fn steps(&mut self, lines: Vec<Line>, hidden: usize, at: (&'a Turn, usize, &'a Scope<'a>)) {
        let (turn, entry, scope) = at;
        for (at, line) in lines.into_iter().enumerate().skip(hidden) {
            let order = if is_over(turn) { at } else { 0 };
            self.line(RowId::Step(line.first().step), move || {
                let row = step_line(&line, turn, entry, scope);
                appearing(row, &line, (entry, order))
            });
        }
    }

    pub(super) fn work_on_now(&mut self, turn: &Turn, entry: usize, scope: &Scope) {
        if let Some(now) = work_on_now(turn, entry, scope) {
            self.row(RowId::WorkOnNow, view::ROW_HEIGHT, || now);
        }
    }

    pub(super) fn thinking(&mut self, turn: &'a Turn, entry: usize, scope: &'a Scope<'a>) {
        let waits_for_words = turn.holds_back_first_word() && !self.ends_with_thought();
        if turn.is_thinking() || waits_for_words {
            let still = Shown::still_thinking(&turn.live);
            self.row(RowId::Thinking, view::ROW_HEIGHT, move || {
                view::part(still, 0, turn, entry, scope)
            });
        }
    }

    fn thought(&mut self, took: Option<Duration>, at: (&'a Turn, usize, &'a Scope<'a>)) {
        let (turn, entry, scope) = at;
        if let Some(took) = took {
            self.row(RowId::Thought, view::ROW_HEIGHT, move || {
                view::part(Shown::thought_for(took), 0, turn, entry, scope)
            });
        }
    }

    fn ends_with_thought(&self) -> bool {
        self.pieces
            .last()
            .is_some_and(|piece| piece.id == RowId::Thought)
    }

    fn part(&mut self, shown: Shown, index: usize, at: (&'a Turn, usize, &'a Scope<'a>)) {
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

    fn text(&mut self, text: &str, index: usize, at: (&'a Turn, usize, &'a Scope<'a>)) {
        let (turn, entry, scope) = at;
        let at = (entry, index);
        let newest = self.newest.as_ref().filter(|newest| newest.part == index);
        let fading = newest.map(|newest| newest.fading.clone());
        let mut leaving = match &fading {
            Some(_) if !self.ends_with_thought() => view::leaving_thinking(&turn.live),
            Some(_) | None => None,
        };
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
            let leaving = leaving.take();
            self.pieces.push(Piece {
                id: RowId::Block(at.1, doc.first_id(block)),
                around: (above, below),
                guess: doc.guessed_height(block, scope),
                draw: Box::new(move || {
                    let words = doc.draw(block, at, scope, fading.as_deref());
                    match leaving {
                        Some(row) => over_first_words(row, words),
                        None => words,
                    }
                }),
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

fn over_first_words(leaving: Div, words: AnyElement) -> AnyElement {
    let row = div().absolute().top(px(-TEXT_ROOM)).left_0().child(leaving);
    div().relative().child(words).child(row).into_any_element()
}

fn appearing(row: Div, line: &Line, (entry, order): (usize, usize)) -> AnyElement {
    let id = (
        SharedString::from(format!("step-{entry}")),
        line.first().step,
    );
    motion::rise_in(row.relative(), id, order).into_any_element()
}

fn finished_heading(turn: &Turn, lines: &[&Line]) -> Div {
    let calls = || lines.iter().flat_map(|line| &line.calls);
    let words = match turn.live.clock.worked() {
        Some(worked) => view::worked_for(worked),
        None => match (counted(calls()), calls().count()) {
            (detail, _) if !detail.is_empty() => capitalized(&detail),
            (_, 1) => "1 step".to_owned(),
            (_, count) => format!("{count} steps"),
        },
    };
    let edited = calls()
        .filter(|call| call.tool == Tool::Changed && call.end == StepEnd::Done)
        .map(|call| call.lines)
        .reduce(Lines::and);
    heading()
        .child(words)
        .children(edited.and_then(lines_changed))
}

fn heading() -> Div {
    div().flex().items_center().gap(px(10.))
}

fn earlier_heading(turn: &Turn, lines: &[&Line]) -> Div {
    if turn.steps_are_open() {
        return heading().child("Show fewer steps");
    }
    let mut icons: Vec<Icon> = Vec::new();
    for line in lines {
        let icon = line.first().tool.icon();
        if !icons.contains(&icon) {
            icons.push(icon);
        }
    }
    heading()
        .children(
            icons
                .into_iter()
                .map(|icon| icon.render(view::ICON_SIDE, theme::text_muted())),
        )
        .child(format!("{} earlier steps", lines.len()))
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

fn line_shows(boxes: &[Work<'_>], is_open: bool) -> LineShows {
    match boxes.first() {
        Some(Work { ending: None, .. }) if is_open => LineShows::ItsFiles,
        Some(_) if is_open => LineShows::ItsCommands,
        _ => LineShows::OnlyItself,
    }
}

fn step_line(line: &Line, turn: &Turn, entry: usize, scope: &Scope) -> Div {
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::TurnPart);
    let step = line.first().step;
    let boxes: Vec<Work<'_>> = line
        .calls
        .iter()
        .filter_map(|call| {
            let part = &turn.live.parts[call.step];
            work_of(part, scope.thread.folder).map(|work| work.ended(call))
        })
        .collect();
    let can_open = boxes.len() > 1 || boxes.iter().any(|work| work.body != Body::Nothing);
    let is_open = can_open && turn.is_step_open(step);
    let shows = line_shows(&boxes, is_open);
    let outcome = line.outcome(shows);
    let details = line.details(shows);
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
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(row)
        .when(is_open, |line| {
            line.child(
                div()
                    .debug_selector(|| format!("opened-{entry}-{step}"))
                    .pt(px(4.))
                    .pb(px(8.))
                    .pl(px(view::ICON_COLUMN + view::ICON_GAP))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(boxes.iter().enumerate().map(|(at, work)| {
                        let id = format!("output-{entry}-{step}-{at}");
                        theme::on_card(|| work_box(box_heading(work, scope.style), work, id))
                    })),
            )
        })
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct Work<'a> {
    tool: Tool,
    what: SharedString,
    body: Body<'a>,
    ending: Option<Ending>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Ending {
    end: StepEnd,
    took: SharedString,
}

impl Ending {
    fn word(&self) -> &'static str {
        match self.end {
            StepEnd::Running => "Running",
            StepEnd::Done => "Done",
            StepEnd::Failed => "Failed",
            StepEnd::Refused => "Not allowed",
            StepEnd::CutShort => "Did not finish",
        }
    }

    fn color(&self) -> Rgba {
        match self.end {
            StepEnd::Failed | StepEnd::Refused => theme::coral(),
            StepEnd::Running | StepEnd::Done | StepEnd::CutShort => theme::text_soft(),
        }
    }
}

impl Work<'_> {
    fn heading(&self, row: Div, style: &CodeStyle) -> Div {
        if self.tool == Tool::Run || matches!(self.body, Body::Output(_)) {
            row.text_color(style.plain)
                .child(style.command(self.what.clone()))
        } else {
            row.child(self.what.clone())
        }
    }

    fn ended(mut self, call: &Call) -> Self {
        self.ending = matches!(self.body, Body::Output(_)).then(|| Ending {
            end: call.end,
            took: call.facts.took().map(short_time).unwrap_or_default().into(),
        });
        self
    }
}

fn work_of<'a>(part: &'a Part, folder: &Path) -> Option<Work<'a>> {
    let Step { tool, target } = step_of(part, folder)?;
    let (what, body) = match part {
        Part::Command {
            command, output, ..
        } => (as_shown::command(command), Body::Output(output.trim_end())),
        Part::Changes { edits, .. } if !edits.diff.is_empty() => (target, Body::Diff(&edits.diff)),
        _ => (target, Body::Nothing),
    };
    Some(Work {
        tool,
        what,
        body,
        ending: None,
    })
}

fn work_on_now(turn: &Turn, entry: usize, scope: &Scope) -> Option<AnyElement> {
    if turn.status() != Status::Working {
        return None;
    }
    let step = turn
        .live
        .step_on_now()
        .filter(|&step| !turn.is_step_shown_elsewhere(step))?;
    let mut work = work_of(&turn.live.parts[step], scope.thread.folder)?;
    let can_open = work.body != Body::Nothing;
    let act = scope.act.clone();
    let toggle = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
        act(entry, Act::Toggle(step), window, cx);
    };
    let on_now = div().debug_selector(|| "work-on-now".to_owned());
    let on_now = if can_open && turn.is_step_open(step) {
        let newest;
        if let Body::Output(output) = work.body {
            newest = newest_lines(output);
            work.body = Body::Output(&newest);
            work.ending = Some(Ending {
                end: StepEnd::Running,
                took: SharedString::default(),
            });
        }
        let shown = theme::on_card(|| {
            let heading = box_heading(&work, scope.style)
                .id(("close-work", entry))
                .debug_selector(|| "close-work".to_owned())
                .tab_index(0)
                .cursor_pointer()
                .hover(|style| style.text_color(theme::text()))
                .on_click(toggle)
                .child(
                    div()
                        .h(px(scaled(OUTPUT_LINE)))
                        .flex()
                        .items_center()
                        .child(chevron(Icon::CHEVRON_DOWN)),
                );
            work_box(heading, &work, format!("output-now-{entry}"))
        });
        on_now.pt(px(4.)).pb(px(2.)).child(shown)
    } else {
        on_now.child(
            closed_work(&work, entry, scope.style).when(can_open, |row| {
                row.tab_index(0)
                    .cursor_pointer()
                    .hover(|style| style.text_color(theme::text()))
                    .on_click(toggle)
                    .child(chevron(Icon::CHEVRON_RIGHT))
            }),
        )
    };
    Some(on_now.into_any_element())
}

fn closed_work(work: &Work<'_>, entry: usize, style: &CodeStyle) -> Stateful<Div> {
    let icon = work.tool.icon();
    view::status_row(icon.render(view::ICON_SIDE, theme::text_muted()))
        .id(("open-work", entry))
        .debug_selector(|| "open-work".to_owned())
        .rounded(px(6.))
        .text_color(theme::text_muted())
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(theme::MONO_FONT)
                .text_size(px(scaled(BOX_TEXT)))
                .map(|row| work.heading(row, style)),
        )
}

fn chevron(icon: Icon) -> Svg {
    icon.render(12., theme::text_muted()).flex_none()
}

pub(crate) fn newest_lines(output: &str) -> SharedString {
    let lines: Vec<&str> = output.lines().collect();
    lines[lines.len().saturating_sub(LIVE_LINES)..]
        .join("\n")
        .into()
}

fn box_heading(work: &Work<'_>, style: &CodeStyle) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(9.))
        .px(px(12.))
        .py(px(7.))
        .text_color(theme::text_soft())
        .child(
            div()
                .flex_none()
                .h(px(scaled(OUTPUT_LINE)))
                .flex()
                .items_center()
                .child(work.tool.icon().render(13., theme::text_muted())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .line_clamp(6)
                .map(|row| work.heading(row, style)),
        )
}

fn box_foot(ending: &Ending) -> Div {
    div()
        .debug_selector(|| "box-foot".to_owned())
        .flex()
        .gap(px(9.))
        .px(px(12.))
        .py(px(6.))
        .border_t_1()
        .border_color(theme::divider())
        .font_family(theme::UI_FONT)
        .text_color(theme::text_muted())
        .child(div().text_color(ending.color()).child(ending.word()))
        .child(ending.took.clone())
}

fn work_box(heading: impl IntoElement, work: &Work<'_>, id: String) -> Div {
    let line = |color: Rgba, text: &str| {
        div()
            .whitespace_nowrap()
            .min_h(px(scaled(OUTPUT_LINE)))
            .text_color(color)
            .child(text.to_owned())
    };
    let lines: Vec<Div> = match &work.body {
        Body::Nothing => Vec::new(),
        Body::Output(output) => output
            .lines()
            .map(|text| line(theme::text_muted(), text))
            .collect(),
        Body::Diff(diff) => diff
            .lines()
            .map(|text| match text.as_bytes().first() {
                Some(b'+') => line(theme::green(), text),
                Some(b'-') => line(theme::coral(), text),
                _ => line(theme::text_muted(), text),
            })
            .collect(),
    };
    div()
        .w_full()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.09))
        .bg(theme::well(0.6))
        .overflow_hidden()
        .font_family(theme::MONO_FONT)
        .text_size(px(scaled(BOX_TEXT)))
        .line_height(px(scaled(OUTPUT_LINE)))
        .child(heading)
        .when(!lines.is_empty(), |shown| {
            shown.child(motion::scrolls_inside(
                div()
                    .id(SharedString::from(id))
                    .max_h(px(OUTPUT_HEIGHT))
                    .overflow_scroll()
                    .flex()
                    .flex_col()
                    .items_start()
                    .px(px(12.))
                    .pt(px(7.))
                    .pb(px(9.))
                    .border_t_1()
                    .border_color(theme::divider())
                    .children(lines),
            ))
        })
        .children(work.ending.as_ref().map(box_foot))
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

    fn said(calls: Vec<Call>) -> Vec<String> {
        joined(calls.into_iter())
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
        let lines = joined(calls.into_iter());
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
            ..call(Tool::Run, "cargo test", "")
        };
        let lines = joined(
            [
                call(Tool::Run, "ls", ""),
                failed,
                call(Tool::Run, "pwd", ""),
            ]
            .into_iter(),
        );
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].outcome(LineShows::OnlyItself), "failed");
        assert_eq!(
            lines[1].outcome(LineShows::ItsCommands),
            "",
            "the opened command says it"
        );
        assert_eq!(lines[0].outcome(LineShows::OnlyItself), "");
    }

    #[test]
    fn a_line_says_how_a_step_ended_only_when_its_words_do_not() {
        let said = |tool, reason, end| {
            let ended = Call {
                end,
                ..call(tool, "a.rs", reason)
            };
            Line { calls: vec![ended] }.outcome(LineShows::OnlyItself)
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
    fn the_last_four_steps_stay_until_the_turn_ends() {
        for (lines, folded) in [(1, 0), (4, 0), (5, 0), (6, 2), (10, 6)] {
            assert_eq!(folded_away(lines, false), folded, "{lines} steps");
            assert_eq!(folded_away(lines, true), lines);
        }
    }

    #[test]
    fn hovering_tells_the_command_and_how_long_it_took() {
        let mut explained = call(Tool::Run, "cargo test", "Check that it works");
        explained.facts.time = crate::live::StepTime::Took(Duration::from_secs(72));
        let details = |call: Call| Line { calls: vec![call] }.details(LineShows::OnlyItself);
        assert_eq!(details(explained), "cargo test, 1m 12s");
        assert_eq!(details(call(Tool::Read, "a.rs", "")), "");
    }

    #[test]
    fn a_running_command_shows_its_newest_lines() {
        let output: Vec<String> = (1..=30).map(|line| format!("line {line}")).collect();
        let shown = newest_lines(&output.join("\n"));
        assert!(shown.starts_with("line 21") && shown.ends_with("line 30"));
    }
}
