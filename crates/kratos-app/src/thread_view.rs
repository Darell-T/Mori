use std::{collections::HashMap, path::Path, rc::Rc, time::Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px,
};
use kratos_protocol::AdviceWeight;

use crate::{
    agent::{self, Act, InChat, Planned, Turn},
    assets::Icon,
    attached,
    chat_scrollbar::chat_scrollbar,
    file_link::ProjectFileLinks,
    frost::{self, floating_shadow},
    helpers::{Helper, Talk, TalkKind},
    live::Note,
    markdown::{self, Passage, Scope},
    motion,
    nearby::{ABOVE_EACH, ABOVE_FIRST, BESIDE, Unmeasured},
    picture,
    proof_line::{Offers, ProofPlace, proof_line},
    review_line::{Newest, ReviewPlace, review_line},
    skills,
    takeover::takeover_line,
    test_row::test_row,
    text_size::scaled,
    theme,
    threads::{Entry, Thread},
    turn_marks::turn_marks,
    ui::WindowAction,
    viewer::Pictures,
};

const SENT_PICTURE: (f32, f32) = (176., 98.);
const WIDTH: f32 = 720.;
const BUBBLE_WIDTH: f32 = 520.;
const BUBBLE_RADIUS: f32 = 16.;
const BUBBLE_TEXT: f32 = 14.;
const JUMP_BUTTON: f32 = 32.;
const TITLE_LENGTH: usize = 40;

pub(crate) fn title_from(message: &str) -> SharedString {
    let line = message.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= TITLE_LENGTH {
        return line.to_owned().into();
    }
    let cut: String = line.chars().take(TITLE_LENGTH).collect();
    let words = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", words.trim_end()).into()
}

type JumpToTurn = Rc<dyn Fn(usize, &mut Window, &mut App)>;

pub(crate) struct Jumps {
    pub(crate) to_newest: WindowAction,
    pub(crate) to_turn: JumpToTurn,
}

struct Messages<'a> {
    thread: &'a Thread,
    status: InChat,
    scope: &'a Scope<'a>,
    last_turn: Option<usize>,
}

impl<'a> Messages<'a> {
    fn of(thread: &'a Thread, status: InChat, scope: &'a Scope<'a>) -> Self {
        Self {
            thread,
            status,
            scope,
            last_turn: thread
                .entries
                .iter()
                .rposition(|entry| matches!(entry, Entry::Agent(_))),
        }
    }

    fn planned(&self, index: usize) -> Option<Planned<'a>> {
        let entries = &self.thread.entries;
        let Entry::Agent(turn) = &entries[index] else {
            return None;
        };
        if self
            .thread
            .unsent()
            .is_some_and(|(entry, _)| entry == index)
        {
            return None;
        }
        let prompt = match index.checked_sub(1).map(|before| &entries[before]) {
            Some(Entry::You { .. }) => agent::Prompt::YourMessage,
            Some(Entry::Agent(_) | Entry::TookOver(_) | Entry::FromSideChat(_)) | None => {
                agent::Prompt::NoMessage
            }
        };
        let position = agent::Position {
            entry: index,
            is_last: self.last_turn == Some(index),
            prompt,
            status: self.status.clone(),
        };
        let proof = proof_under(self.thread, turn, index, self.last_turn, self.scope);
        let review = review_under(self.thread, turn, index, self.scope);
        let below = below_answer([proof, review]);
        Some(agent::planned(turn, position, below, self.scope))
    }

    fn drawn(&self, index: usize, planned: Option<Planned>) -> AnyElement {
        let nearby = &self.thread.nearby;
        let shown = match (&self.thread.entries[index], planned) {
            (_, Some(turn)) => turn.draw(nearby.rows_drawn(index), |row, content| {
                nearby.tracked_row(index, row, content)
            }),
            (Entry::You { text, files }, None) => {
                bubble(text.clone(), files, index, self.scope).into_any_element()
            }
            (Entry::TookOver(takeover), None) => takeover_line(takeover).into_any_element(),
            (Entry::FromSideChat(text), None) => {
                from_side_chat(text.clone(), index, self.scope).into_any_element()
            }
            (Entry::Agent(_), None) => div().into_any_element(),
        };
        let arrived = nearby.arrived(index);
        let message = div()
            .id(("entry", index))
            .debug_selector(|| format!("entry-{index}"))
            .w_full()
            .max_w(px(WIDTH))
            .when(arrived < 1., |message| {
                message
                    .opacity(arrived)
                    .top(px(motion::RISE_OFFSET_Y * (1. - arrived)))
            })
            .when(self.thread.first_unseen() == Some(index), |message| {
                message.child(new_since_line())
            })
            .child(shown);
        let row = div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(ABOVE_EACH))
            .child(message);
        nearby.tracked(index, row.into_any_element())
    }
}

pub(crate) fn thread(
    thread: &Thread,
    scope: &Scope,
    jumps: &Jumps,
    insets @ (left, right): (f32, f32),
    status: InChat,
    (find_bar, composer): (Option<AnyElement>, Option<AnyElement>),
) -> impl IntoElement {
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::TranscriptRender);
    thread.kept.next_frame();
    let entries = &thread.entries;
    let transcript = &thread.transcript;
    let nearby = &thread.nearby;
    let tail = below_the_messages(thread, &status, scope);
    let messages = Messages::of(thread, status, scope);
    let mut planned: HashMap<usize, Planned> = HashMap::new();
    let stretch = nearby.lay_out(entries.len(), |index| {
        let turn = messages.planned(index)?;
        let rows = turn.rows();
        planned.insert(index, turn);
        Some(rows)
    });
    if messages
        .last_turn
        .is_none_or(|turn| !planned.contains_key(&turn))
    {
        thread.finish_writing();
    }
    let started = Instant::now();
    let unmeasured: Vec<(usize, AnyElement)> = stretch
        .to_measure
        .into_iter()
        .map(|index| (index, messages.drawn(index, planned.remove(&index))))
        .collect();
    let unmeasured = Unmeasured {
        entries: unmeasured,
        build_time: started.elapsed(),
    };
    let drawn: Vec<AnyElement> = stretch
        .drawn
        .map(|index| messages.drawn(index, planned.remove(&index)))
        .collect();
    let skipped = |height: f32| div().flex_none().h(px(height));
    let list = between(div(), insets)
        .id("transcript")
        .track_scroll(&transcript.handle)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .pt(px(ABOVE_FIRST))
        .pb(px(12.))
        .child(skipped(stretch.above))
        .children(drawn)
        .child(skipped(stretch.below))
        .children(tail);
    let over_messages = div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(left))
        .right(px(right))
        .child(nearby.measure(unmeasured, WIDTH))
        .child(thread.selection.mouse(transcript))
        .when(thread.is_revealing(), |view| view.child(next_words()))
        .when(!transcript.is_at_end(), |view| {
            let button = theme::on_card(|| jump_button(jumps.to_newest.clone()));
            view.child(transcript.holding(button))
        });
    let transcript_view = transcript
        .over(nearby.settled(list))
        .child(over_messages)
        .children(turn_marks(entries, thread, (left, WIDTH), |entry| {
            let to_turn = jumps.to_turn.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| to_turn(entry, window, cx))
        }))
        .child(chat_scrollbar(transcript));
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .children(find_bar.map(|bar| between(above_chat(bar), insets)))
        .child(transcript_view)
        .children(
            composer.map(|composer| transcript.holding(between(composer_place(composer), insets))),
        )
}

fn between(place: Div, (left, right): (f32, f32)) -> Div {
    place.pl(px(left + BESIDE)).pr(px(right + BESIDE))
}

fn below_the_messages(thread: &Thread, status: &InChat, scope: &Scope) -> Option<AnyElement> {
    let run = thread.tests.running();
    let advisor = match status {
        InChat::Shown(advisor) if thread.live_step(scope.thread.folder).is_none() => {
            advisor.clone()
        }
        InChat::Shown(_) | InChat::Hidden => None,
    };
    if run.is_none() && advisor.is_none() {
        return None;
    }
    let shown = div()
        .w_full()
        .max_w(px(WIDTH))
        .flex()
        .flex_col()
        .children(run.map(|run| test_row(&run, scope)))
        .children(advisor.map(|label| div().w_full().flex().justify_end().child(label)));
    let row = div()
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(8.))
        .child(shown);
    Some(row.into_any_element())
}

fn next_words() -> impl IntoElement {
    canvas(
        |_, window, cx| {
            motion::beat(window, cx);
        },
        |_, (), _, _| {},
    )
    .absolute()
    .size_0()
}

fn proof_under(
    thread: &Thread,
    turn: &Turn,
    entry: usize,
    last_turn: Option<usize>,
    scope: &Scope,
) -> Option<AnyElement> {
    let work = turn.checked.as_deref()?;
    let is_last = last_turn == Some(entry);
    let offers = if is_last && thread.tests.can_start() {
        Offers::Shown
    } else {
        Offers::Hidden
    };
    let place = ProofPlace {
        entry,
        offers,
        projects_command: thread.projects_test_command.as_deref(),
        problem: thread.tests.why_no_result().filter(|_| is_last),
    };
    proof_line(work, work.rows(&turn.live.parts), &place, scope)
}

fn review_under(thread: &Thread, turn: &Turn, entry: usize, scope: &Scope) -> Option<AnyElement> {
    let review = turn.review.as_deref()?;
    let newest = thread.newest_review().map(|(at, _)| at);
    let reviewer = review.reviewer().and_then(|id| thread.helpers.get(&id));
    let place = ReviewPlace {
        entry,
        newest: if newest == Some(entry) {
            Newest::Yes
        } else {
            Newest::No
        },
        runs_on: reviewer.map(Helper::icon),
        act: scope.act,
    };
    review_line(review, &place)
}

fn below_answer(lines: [Option<AnyElement>; 2]) -> Option<AnyElement> {
    let lines: Vec<AnyElement> = lines.into_iter().flatten().collect();
    (!lines.is_empty()).then(|| div().children(lines).into_any_element())
}

fn above_chat(find_bar: AnyElement) -> Div {
    div().flex_none().flex().justify_center().pt(px(10.)).child(
        div()
            .w_full()
            .max_w(px(WIDTH))
            .flex()
            .justify_end()
            .child(find_bar),
    )
}

pub(crate) fn passages(thread: &Thread, files: &ProjectFileLinks, folder: &Path) -> Vec<Passage> {
    thread
        .entries
        .iter()
        .enumerate()
        .flat_map(|(index, entry)| match entry {
            Entry::You { text, .. } | Entry::FromSideChat(text) => {
                markdown::typed_words(text, (index, 0), files)
            }
            Entry::Agent(turn) => turn.passages(index, files, folder),
            Entry::TookOver(_) => Vec::new(),
        })
        .collect()
}

pub(crate) fn composer_place(composer: AnyElement) -> Div {
    div()
        .flex()
        .justify_center()
        .pt(px(12.))
        .pb(px(20.))
        .px(px(24.))
        .child(div().w_full().max_w(px(WIDTH)).child(composer))
}

fn new_since_line() -> impl IntoElement {
    let rule = || div().flex_1().h(px(1.)).bg(theme::divider());
    div()
        .debug_selector(|| "new-since".to_owned())
        .pb(px(18.))
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .child(rule())
        .child("New since your last visit")
        .child(rule())
}

fn jump_button(jump_to_newest: WindowAction) -> impl IntoElement {
    div()
        .absolute()
        .bottom(px(6.))
        .left_0()
        .w_full()
        .flex()
        .justify_center()
        .child(motion::passes_scroll_on(
            div()
                .id("jump-to-newest")
                .debug_selector(|| "jump-to-newest".to_owned())
                .size(px(JUMP_BUTTON))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme::glass_rim())
                .bg(theme::surface(1.))
                .shadow(vec![floating_shadow()])
                .cursor_pointer()
                .hover(|style| style.bg(theme::blend(theme::surface(1.), theme::text(), 0.08)))
                .on_click(move |_, window, cx| jump_to_newest(window, cx))
                .child(Icon::ARROW_DOWN.render(15., theme::text_soft())),
        ))
}

fn bubble(
    text: SharedString,
    files: &[SharedString],
    entry: usize,
    scope: &Scope,
) -> impl IntoElement {
    let group: SharedString = format!("you-{entry}").into();
    your_words(text, files, (entry, 0), scope)
        .id(("you", entry))
        .group(group.clone())
        .child(agent::actions(
            entry,
            &[(Icon::COPY, Act::Copy), (Icon::PEN, Act::Edit)],
            false,
            group,
            scope,
        ))
}

pub(crate) fn note(
    note: &Note,
    at: (usize, usize),
    shown_index: usize,
    scope: &Scope,
) -> AnyElement {
    let name = format!("note-{}-{}", at.0, at.1);
    let group = SharedString::from(name.clone());
    your_words(note.text.clone(), &note.files, (at.0, shown_index), scope)
        .id(group.clone())
        .debug_selector(|| name)
        .group(group.clone())
        .pt(px(10.))
        .child(agent::copy_note(at, note.text.clone(), group, scope))
        .into_any_element()
}

pub(crate) fn heard(talk: &Talk, at: (usize, usize), scope: &Scope) -> impl IntoElement {
    let from = div()
        .flex()
        .items_center()
        .gap(px(7.))
        .text_size(px(scaled(13.)))
        .text_color(theme::text_muted())
        .child(talk.icon().logo(13.))
        .child(sender(talk.name.clone()))
        .when(talk.kind == TalkKind::Advised(AdviceWeight::Stop), |from| {
            from.child(
                div()
                    .debug_selector(|| "stopped-the-agent".to_owned())
                    .text_color(theme::coral())
                    .child("stopped the agent"),
            )
        });
    div()
        .when(matches!(talk.kind, TalkKind::Advised(_)), |bubble| {
            bubble.debug_selector(|| "advisor-bubble".to_owned())
        })
        .py(px(8.))
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.))
        .child(from)
        .child(your_words(talk.text.clone(), &[], at, scope))
}

fn from_side_chat(text: SharedString, entry: usize, scope: &Scope) -> impl IntoElement {
    div()
        .debug_selector(|| "from-side-chat".to_owned())
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(scaled(13.)))
                .text_color(theme::text_muted())
                .child("From the side chat"),
        )
        .child(your_words(text, &[], (entry, 0), scope))
}

fn sender(name: SharedString) -> Div {
    let selector = format!("sent-by-{name}");
    div().debug_selector(|| selector).child(name)
}

fn your_words(
    text: SharedString,
    files: &[SharedString],
    at: (usize, usize),
    scope: &Scope,
) -> Div {
    let sent: Vec<AnyElement> = files
        .iter()
        .enumerate()
        .filter(|(_, file)| !skills::is_skill(file))
        .map(|(index, file)| {
            if !picture::is_picture(file) {
                return sent_file(file);
            }
            let act = scope.act.clone();
            let pictures = Pictures::opened_at(index, files);
            sent_picture(file, (at, index), move |window, cx| {
                act(at.0, Act::SeePictures(pictures.clone()), window, cx);
            })
        })
        .collect();
    let words = (!text.trim().is_empty()).then(|| {
        frost::bubble(
            BUBBLE_RADIUS,
            div()
                .debug_selector(move || format!("words-{}-{}", at.0, at.1))
                .max_w(px(BUBBLE_WIDTH))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(BUBBLE_RADIUS))
                .border_1()
                .border_color(theme::ink(0.1))
                .text_size(px(scaled(BUBBLE_TEXT)))
                .line_height(px(scaled(21.)))
                .child(theme::on_card(|| {
                    markdown::as_typed(text, scaled(BUBBLE_TEXT), at, scope)
                })),
        )
    });
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.))
        .when(!sent.is_empty(), |bubble| {
            bubble.child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(6.))
                    .children(sent),
            )
        })
        .children(words)
}

fn sent_picture(
    file: &SharedString,
    ((entry, part), index): ((usize, usize), usize),
    see: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("sent-{entry}-{part}-{index}")))
        .debug_selector(move || format!("sent-picture-{index}"))
        .tab_index(0)
        .rounded(px(12.))
        .cursor_pointer()
        .on_click(move |_, window, cx| see(window, cx))
        .child(
            picture::preview(file)
                .w(px(SENT_PICTURE.0))
                .h(px(SENT_PICTURE.1))
                .rounded(px(12.))
                .border_1()
                .border_color(theme::ink(0.1)),
        )
        .into_any_element()
}

fn sent_file(name: &SharedString) -> AnyElement {
    div()
        .h(px(26.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(8.))
        .bg(theme::on_glass())
        .text_size(px(12.))
        .text_color(theme::text_soft())
        .child(attached::icon(&attached::label(name)).render(13.))
        .child(attached::label(name))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_first_line_is_the_title() {
        assert_eq!(
            title_from("Fix the sidebar\nand the tray"),
            "Fix the sidebar"
        );
    }

    #[test]
    fn a_title_never_shows_backticks() {
        let title = title_from("Fix `main.rs` and `lib.rs`");
        assert_eq!(
            Thread::new(0, title, crate::provider::Model::default())
                .title
                .as_ref(),
            "Fix main.rs and lib.rs"
        );
    }

    #[test]
    fn a_long_first_line_is_cut_at_a_word() {
        let title =
            title_from("Refactor the sidebar into its own crate and move the usage panel too");
        assert_eq!(title, "Refactor the sidebar into its own crate…");
        assert!(title.chars().count() <= TITLE_LENGTH + 1);
    }
}
