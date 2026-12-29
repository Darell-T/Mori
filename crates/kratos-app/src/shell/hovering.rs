use std::time::Duration;

use gpui::{Context, SharedString, Task};

use super::{Overlay, Shell};
use crate::{
    answers::option_label,
    approval_box,
    file_link::ProjectFileLinks,
    markdown,
    sidebar::{HoverCard, News, PointedAt, Pointer},
    threads::{Place, Thread, ThreadId, Unopened},
};

const FIRST_CARD: Duration = Duration::from_millis(500);
const NEXT_CARD: Duration = Duration::from_millis(150);
const TIME_TO_REACH_THE_CARD: Duration = Duration::from_millis(250);
const LONGEST_PEEK: usize = 150;

#[derive(Default, PartialEq, Eq)]
enum Mouse {
    #[default]
    Elsewhere,
    On(PointedAt),
}

pub(super) struct Hovering {
    mouse: Mouse,
    open: Option<ThreadId>,
    change: Task<()>,
}

impl Default for Hovering {
    fn default() -> Self {
        Self {
            mouse: Mouse::Elsewhere,
            open: None,
            change: Task::ready(()),
        }
    }
}

impl Shell {
    pub(super) fn point_in_sidebar(&mut self, pointer: Pointer, cx: &mut Context<Self>) {
        let (mouse, wanted) = match pointer {
            Pointer::Arrived(at) => {
                let id = at.thread();
                let is_open_chat = self.place() == Place::Thread(id);
                (Mouse::On(at), (!is_open_chat).then_some(id))
            }
            Pointer::Left(at) if self.hovering.mouse == Mouse::On(at) => (Mouse::Elsewhere, None),
            Pointer::Left(_) => return,
        };
        self.hovering.mouse = mouse;
        if wanted == self.hovering.open {
            self.hovering.change = Task::ready(());
            return;
        }
        let wait = match (wanted, self.hovering.open) {
            (Some(_), None) => FIRST_CARD,
            (Some(_), Some(_)) => NEXT_CARD,
            (None, _) => TIME_TO_REACH_THE_CARD,
        };
        self.hovering.change = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(wait).await;
            shell
                .update(cx, |shell, cx| {
                    shell.hovering.open = wanted;
                    cx.notify();
                })
                .ok();
        });
    }

    pub(super) fn has_hover_card_of(&self, id: ThreadId) -> bool {
        self.hovering.open == Some(id)
    }

    pub(super) fn close_hover_card(&mut self) {
        self.hovering = Hovering::default();
    }

    pub(super) fn hover_card(&self) -> Option<HoverCard<'_>> {
        let id = self.hovering.open?;
        matches!(self.overlay, Overlay::None).then_some(())?;
        let thread = self.thread(id)?;
        let news = news(thread);
        let place = match &news {
            News::Approval(wish) => wish.wants.clone(),
            _ => thread.workspace.place_label(),
        };
        Some(HoverCard {
            id,
            title: thread.title.clone(),
            model: thread.in_charge().model,
            place,
            style: &self.code_style,
            news,
        })
    }

    pub(super) fn choose_answer(&mut self, id: ThreadId, option: usize, cx: &mut Context<Self>) {
        let is_single = self
            .thread(id)
            .and_then(Thread::open_question)
            .is_some_and(|(_, sheet)| sheet.len() == 1);
        if !is_single {
            return;
        }
        if let Some(sheet) = self.thread_mut(id).and_then(Thread::open_sheet_mut) {
            sheet.pick(option);
            self.send_answers_soon(id, cx);
        }
    }
}

fn news(thread: &Thread) -> News {
    if let Some(mut wish) = thread.wish() {
        wish.why = wish.why.as_deref().map(sneak_peek);
        return News::Approval(wish);
    }
    if let Some((_, sheet)) = thread.open_question() {
        let choices = sheet
            .item()
            .filter(|item| sheet.len() == 1 && !item.secret)
            .map(|item| {
                item.options
                    .iter()
                    .map(|option| option_label(&option.label).text.to_owned().into())
                    .collect()
            })
            .unwrap_or_default();
        return News::Question {
            text: sneak_peek(&sheet.headline()),
            choices,
        };
    }
    if let Some(doing) = thread.doing() {
        return News::Doing(sneak_peek(&doing));
    }
    if thread.unopened() == Unopened::StoppedWithError
        && let Some(trouble) = thread.last_trouble()
    {
        return News::Trouble(sneak_peek(&trouble));
    }
    thread.last_words().map_or(News::Nothing, News::Said)
}

fn sneak_peek(text: &str) -> SharedString {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some((end, _)) = line.char_indices().nth(LONGEST_PEEK) else {
        return line.into();
    };
    let cut = &line[..end];
    let whole_words = cut.rsplit_once(' ').map_or(cut, |(words, _)| words);
    format!("{}…", whole_words.trim_end_matches([',', '.', ';', ':'])).into()
}

impl Thread {
    pub(super) fn wish(&self) -> Option<approval_box::Wish> {
        let (_, approvals) = self.waiting_approvals()?;
        approvals.first().map(|approval| {
            let folder = self.workspace.working_folder();
            approval_box::wish(approval, folder, &self.workspace.place_label())
        })
    }

    fn last_words(&self) -> Option<SharedString> {
        let words = self.last_reply()?;
        let plain = markdown::replied(words, (0, 0), &ProjectFileLinks::nowhere())
            .iter()
            .map(|passage| passage.text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        (!plain.is_empty()).then(|| sneak_peek(&plain))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
    use kratos_protocol::{
        AskedIn, Question, QuestionId, ThreadEventBody, TurnChanges, TurnId, TurnOutcome,
    };

    use super::*;
    use crate::{
        agent::Turn,
        answers::sample_item,
        approval_box::sample_command,
        engine::fake::FakeEngine,
        live::sample_event,
        provider::{Maker, ModelIcon, Provider},
        shell::long_thread::open_threads,
        threads::{Entry, Place},
    };

    fn hear(shell: &Entity<Shell>, body: ThreadEventBody, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let thread = shell.thread_mut(1).expect("the other chat");
            if !thread.is_busy() {
                thread.set_remote(kratos_protocol::ThreadId::new("t".into()));
                thread.entries.push(Entry::Agent(Turn::live()));
            }
            shell.apply_live_events(1, vec![sample_event(body)], cx);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn asks_to_run(command: &str) -> ThreadEventBody {
        ThreadEventBody::ApprovalRequested {
            approval: sample_command(command),
        }
    }

    fn ends(outcome: TurnOutcome) -> ThreadEventBody {
        ThreadEventBody::TurnCompleted {
            turn_id: TurnId::new("turn".into()),
            outcome,
            changes: TurnChanges::default(),
            context: None,
            thought_ms: 0,
        }
    }

    fn wait(time: Duration, cx: &mut VisualTestContext) {
        cx.executor()
            .advance_clock(time + Duration::from_millis(10));
        cx.run_until_parked();
    }

    fn move_to(name: &'static str, cx: &mut VisualTestContext) {
        let place = cx
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"));
        cx.simulate_mouse_move(place.center(), None, Modifiers::none());
        cx.run_until_parked();
    }

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let button = cx
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"));
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_card_waits_for_a_rest_and_stays_while_the_mouse_goes_to_it(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        hear(&shell, asks_to_run("npm run reset"), cx);
        move_to("thread-1", cx);
        assert!(cx.debug_bounds("hover-card-1").is_none());
        wait(FIRST_CARD, cx);
        let card = cx.debug_bounds("hover-card-1").expect("the card opens");
        let row = cx.debug_bounds("thread-1").expect("the row");
        assert!(card.left() > row.right(), "the card covers no chat titles");

        let between = point((row.right() + card.left()) / 2., row.center().y);
        cx.simulate_mouse_move(between, None, Modifiers::none());
        cx.run_until_parked();
        move_to("hover-command-1", cx);
        wait(TIME_TO_REACH_THE_CARD, cx);
        assert!(cx.debug_bounds("hover-card-1").is_some());

        cx.simulate_mouse_move(point(px(900.), px(700.)), None, Modifiers::none());
        wait(TIME_TO_REACH_THE_CARD, cx);
        assert!(cx.debug_bounds("hover-card-1").is_none());
    }

    #[test]
    fn a_peek_is_one_short_paragraph() {
        assert_eq!(
            sneak_peek("Done.\n\n  Both  panes\nfit."),
            "Done. Both panes fit."
        );
        let long = sneak_peek(&"a protected read is always denied.\n".repeat(40));
        assert!(long.chars().count() <= LONGEST_PEEK + 1, "{long}");
        assert!(long.ends_with('…') && !long.contains('\n'), "{long}");
        let unbroken = sneak_peek(&"é".repeat(400));
        assert_eq!(unbroken.chars().count(), LONGEST_PEEK + 1);
    }

    #[gpui::test]
    fn a_huge_reply_opens_a_small_card(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        let huge = "1. Every tool request becomes an Action.\n\n".repeat(60);
        hear(&shell, ends(TurnOutcome::Completed), cx);
        shell.update(cx, |shell, cx| {
            let words = crate::shell::long_thread::word("reply", &huge);
            shell
                .thread_mut(1)
                .expect("the other chat")
                .entries
                .push(Entry::Agent(Turn::live()));
            shell.apply_live_events(1, vec![words], cx);
            shell.apply_live_events(1, vec![sample_event(ends(TurnOutcome::Completed))], cx);
            cx.notify();
        });
        cx.run_until_parked();
        move_to("thread-1", cx);
        wait(FIRST_CARD, cx);
        let card = cx.debug_bounds("hover-card-1").expect("the card opens");
        assert!(card.size.height < px(130.), "{card:?}");
        assert!(cx.debug_bounds("peek-1").is_some(), "it shows the reply");
    }

    #[gpui::test]
    fn the_open_chat_never_gets_a_card(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        let is_card_open = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, _| shell.hover_card().is_some())
        };
        move_to("thread-0", cx);
        wait(FIRST_CARD, cx);
        assert!(!is_card_open(cx), "it is already in front of you");
        move_to("thread-1", cx);
        wait(FIRST_CARD, cx);
        assert!(is_card_open(cx));
        click("thread-1", cx);
        assert!(!is_card_open(cx), "it closes as the chat opens");
        wait(FIRST_CARD, cx);
        assert!(!is_card_open(cx), "and stays closed");
    }

    #[gpui::test]
    fn the_card_of_a_working_chat_says_what_it_does(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        shell.update(cx, |shell, _| {
            let thread = shell.thread_mut(1).expect("the other chat");
            thread.entries.push(Entry::Agent(Turn::live()));
            assert!(matches!(news(thread), News::Doing(words) if words == "Thinking"));
        });
    }

    #[gpui::test]
    fn a_command_is_allowed_from_the_card_without_opening_the_chat(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        cx.executor().allow_parking();
        let fake = FakeEngine::start();
        shell.update(cx, |shell, _| {
            shell.engine.connect(fake.engine());
        });
        hear(&shell, asks_to_run("npm run reset"), cx);
        move_to("thread-1", cx);
        wait(FIRST_CARD, cx);
        assert!(cx.debug_bounds("answer-1-Deny").is_some());
        click("answer-1-Allow", cx);
        assert_eq!(fake.sent_to("/api/approvals/a1").len(), 1);
        assert!(cx.debug_bounds("hover-card-1").is_none());
        shell.read_with(cx, |shell, _| assert_eq!(shell.place(), Place::Thread(0)));
    }

    #[gpui::test]
    fn a_question_is_answered_from_the_card(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        let question = Question {
            id: QuestionId::new("q".into()),
            turn_id: TurnId::new("turn".into()),
            items: vec![sample_item(
                "charts",
                "Which library?",
                &["Recharts", "Chart.js"],
            )],
            blocking: true,
            asked_in: AskedIn::Request,
        };
        hear(&shell, ThreadEventBody::QuestionAsked { question }, cx);
        move_to("thread-1", cx);
        wait(FIRST_CARD, cx);
        click("card-choice-1-1", cx);
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(1).expect("the other chat");
            assert!(!thread.needs_you());
            assert_eq!(shell.place(), Place::Thread(0));
        });
    }

    #[gpui::test]
    fn a_chat_that_stopped_with_an_error_needs_you_until_you_open_it(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        hear(
            &shell,
            ends(TurnOutcome::Failed {
                error: "Cut off".into(),
            }),
            cx,
        );
        let state = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, _| {
                let thread = shell.thread(1).expect("the other chat");
                (thread.needs_you(), thread.unopened())
            })
        };
        assert_eq!(state(&shell, cx), (true, Unopened::StoppedWithError));
        assert!(cx.debug_bounds("need-1").is_some());
        click("thread-1", cx);
        assert_eq!(state(&shell, cx), (false, Unopened::Nothing));
    }

    #[gpui::test]
    fn only_a_reply_you_have_not_opened_is_marked_finished(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        hear(&shell, ends(TurnOutcome::Interrupted), cx);
        assert!(cx.debug_bounds("dot-1").is_none());
        hear(&shell, ends(TurnOutcome::Completed), cx);
        assert!(cx.debug_bounds("dot-1").is_some());
        click("thread-1", cx);
        assert!(cx.debug_bounds("dot-1").is_none());
        hear(&shell, ends(TurnOutcome::Completed), cx);
        assert!(
            cx.debug_bounds("dot-1").is_none(),
            "you watched this one end"
        );
    }

    #[gpui::test]
    fn chats_that_ended_before_kratos_opened_are_not_news(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        let event = kratos_protocol::ThreadEvent {
            thread_id: kratos_protocol::ThreadId::new("t".into()),
            seq: kratos_protocol::Seq::new(1),
            at: kratos_protocol::Timestamp::at(std::time::UNIX_EPOCH).expect("a time"),
            event: ends(TurnOutcome::Completed),
        };
        shell.update(cx, |shell, _| {
            let thread = shell.thread_mut(1).expect("the other chat");
            thread.entries.push(Entry::Agent(Turn::live()));
            thread.follow(kratos_api_client::Followed::Event(event));
            assert!(!thread.is_busy());
            assert_eq!(thread.unopened(), Unopened::Nothing);
        });
    }

    #[gpui::test]
    fn the_row_shows_the_maker_and_the_card_names_the_harness(cx: &mut TestAppContext) {
        let (shell, cx) = open_threads(cx, [2, 2]);
        let model = Provider::Antigravity.model_known_as("claude-opus-5-5");
        shell.update(cx, |shell, cx| {
            let thread = shell.thread_mut(1).expect("the other chat");
            thread.defaults.set_model(model);
            cx.notify();
        });
        cx.run_until_parked();
        move_to("thread-1", cx);
        wait(FIRST_CARD, cx);
        assert!(cx.debug_bounds("hover-card-model").is_some());
        shell.read_with(cx, |shell, _| {
            let card = shell.hover_card().expect("the card is open");
            assert_eq!(card.model.icon(), ModelIcon::Maker(Maker::Claude));
            assert_eq!(card.model.label(), "Opus 5.5 in Antigravity");
            let rows = shell.sidebar_rows();
            let row = rows.iter().find(|row| row.id == 1).expect("its row");
            assert_eq!(row.icon, card.model.icon());
        });
    }
}
