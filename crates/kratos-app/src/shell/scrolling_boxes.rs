use std::time::Duration;

use gpui::{Bounds, Entity, Pixels, Point, TestAppContext, VisualTestContext, point, px, size};
use kratos_protocol::{
    ApprovalRequest, CappedText, CommandPurpose, FileChange, FileChangeKind, TestProof,
};

use super::{
    Shell,
    long_thread::{open_threads, scroll_at, settle, start_turn, wheel_at},
};
use crate::{
    agent::Turn,
    approval_box::sample_command,
    live::{End, Part, StepState},
    motion,
    proof::{
        CheckedWork, ProofPart,
        samples::{proof_with, run_of},
    },
    threads::{Entry, Thread},
};

const PLACE: usize = 7;
const COMMAND: &str = "output-";
const GAP: f32 = 1.;

fn lines(count: usize) -> String {
    "one line of output\n".repeat(count)
}

fn ran(output: &str) -> Turn {
    let mut turn = Turn::live();
    turn.live.parts = vec![Part::Command {
        id: "tall".into(),
        command: "cargo build".into(),
        purpose: CommandPurpose::Run,
        output: output.to_owned(),
        exit_code: Some(0),
        state: StepState::Done,
    }];
    turn.live.end = Some(End::Done);
    turn.fold_or_unfold();
    turn.toggle(0);
    turn
}

fn tested(output: &str) -> Turn {
    let mut run = run_of("cargo test", 178, 0);
    run.output = CappedText::new(output, 10_000);
    let mut proof = proof_with(TestProof::Passed { run });
    proof.files = (0..12).map(|at| format!("src/file_{at}.rs")).collect();
    let mut work = CheckedWork::new(proof);
    work.toggle(ProofPart::Line);
    work.toggle(ProofPart::Output);
    let mut turn = Turn::live();
    turn.live.end = Some(End::Done);
    turn.checked = Some(Box::new(work));
    turn
}

struct Chat<'a> {
    shell: Entity<Shell>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Chat<'a> {
    fn with(turn: Turn, cx: &'a mut TestAppContext) -> Self {
        let (shell, cx) = open_threads(cx, [16]);
        shell.update(cx, |shell, cx| {
            let thread = shell.thread_mut(0).expect("the chat");
            thread.entries[PLACE] = Entry::Agent(turn);
            thread.nearby.changed_from(PLACE);
            cx.notify();
        });
        settle(cx);
        shell.update(cx, |shell, cx| {
            shell.jump_to_turn(0, PLACE);
            cx.notify();
        });
        settle(cx);
        Self { shell, cx }
    }

    fn read<T>(&self, read: impl FnOnce(&Thread) -> T) -> T {
        self.shell
            .read_with(self.cx, |shell, _| read(shell.thread(0).expect("the chat")))
    }

    fn scrolled(&self) -> f32 {
        self.read(|thread| -f32::from(thread.transcript.handle.offset().y))
    }

    fn inner(&self, name: &str) -> (Bounds<Pixels>, f32) {
        self.read(|thread| thread.transcript.box_inside(name))
            .unwrap_or_else(|| panic!("{name} is drawn"))
    }

    fn inside(&self, name: &str) -> f32 {
        self.inner(name).1
    }

    fn middle_of(&self, name: &str) -> Point<Pixels> {
        self.inner(name).0.center()
    }

    fn turns(&mut self, at: Point<Pixels>, down: f32) {
        scroll_at(at, -down, self.cx);
    }

    fn moved(&self, from: f32, by: f32) {
        let now = self.scrolled();
        assert!(near(now - from, by), "the chat went {from} to {now}");
    }
}

fn near(one: f32, other: f32) -> bool {
    (one - other).abs() <= GAP
}

#[gpui::test]
fn the_middle_of_a_tall_command_scrolls_alone(cx: &mut TestAppContext) {
    let mut chat = Chat::with(ran(&lines(60)), cx);
    let (at, before) = (chat.middle_of(COMMAND), chat.scrolled());
    chat.turns(at, 100.);
    assert!(near(chat.inside(COMMAND), 100.));
    chat.turns(at, -40.);
    assert!(near(chat.inside(COMMAND), 60.));
    chat.moved(before, 0.);
}

#[gpui::test]
fn what_a_command_has_no_room_for_moves_the_chat_in_the_same_turn(cx: &mut TestAppContext) {
    let mut chat = Chat::with(ran(&lines(20)), cx);
    let (at, before) = (chat.middle_of(COMMAND), chat.scrolled());
    chat.turns(at, 50.);
    chat.turns(at, -80.);
    assert!(near(chat.inside(COMMAND), 0.), "it is back at its top");
    chat.moved(before, -30.);
    let (at, before) = (chat.middle_of(COMMAND), chat.scrolled());
    chat.turns(at, 300.);
    let room = chat.inside(COMMAND);
    assert!(room > 100. && room < 250., "it went to its end: {room}");
    chat.moved(before, 300. - room);
}

#[gpui::test]
fn a_short_command_lets_the_chat_scroll_at_once(cx: &mut TestAppContext) {
    let mut chat = Chat::with(ran(&lines(3)), cx);
    let (at, before) = (chat.middle_of(COMMAND), chat.scrolled());
    chat.turns(at, -60.);
    assert!(near(chat.inside(COMMAND), 0.));
    chat.moved(before, -60.);
}

#[gpui::test]
fn output_inside_a_list_passes_scroll_to_the_list_and_then_the_chat(cx: &mut TestAppContext) {
    let mut chat = Chat::with(tested(&lines(40)), cx);
    let list = chat.middle_of("proof-rows");
    chat.turns(list, 280.);
    let (at, before) = (chat.middle_of("proof-output"), chat.scrolled());
    let in_list = chat.inside("proof-rows");
    assert!(in_list > 100.);
    chat.turns(at, 50.);
    assert!(near(chat.inside("proof-output"), 50.));
    assert!(near(chat.inside("proof-rows"), in_list));
    chat.turns(at, -70.);
    assert!(near(chat.inside("proof-output"), 0.));
    assert!(near(chat.inside("proof-rows"), in_list - 20.));
    chat.moved(before, 0.);
    let at = chat.middle_of("proof-output");
    chat.turns(at, -in_list);
    assert!(near(chat.inside("proof-rows"), 0.));
    chat.moved(before, -20.);
}

#[gpui::test]
fn a_command_that_slides_under_the_pointer_waits_for_the_turn_to_end(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let mut chat = Chat::with(ran(&lines(60)), cx);
    let (bounds, _) = chat.inner(COMMAND);
    chat.turns(bounds.center(), -300.);
    let (bounds, _) = chat.inner(COMMAND);
    let above = point(bounds.center().x, bounds.top() - px(20.));
    let slide = |chat: &mut Chat| {
        wheel_at(above, -30., chat.cx);
        motion::advance(Duration::from_millis(100));
        chat.cx.run_until_parked();
        chat.cx.update(|window, cx| window.simulate_next_frame(cx));
    };
    for _ in 0..6 {
        slide(&mut chat);
    }
    let (bounds, scrolled) = chat.inner(COMMAND);
    assert!(bounds.contains(&above), "it slid under the pointer");
    assert!(near(scrolled, 0.), "the chat kept the scroll");
    motion::advance(Duration::from_millis(200));
    chat.turns(above, 30.);
    assert!(near(chat.inside(COMMAND), 30.), "a new turn is its own");
}

#[gpui::test]
fn a_floating_pane_keeps_scroll_away_from_the_chat_and_its_boxes(cx: &mut TestAppContext) {
    let mut chat = Chat::with(ran(&lines(60)), cx);
    let (at, before) = (chat.middle_of(COMMAND), chat.scrolled());
    chat.cx.simulate_keystrokes("secondary-k");
    settle(chat.cx);
    chat.turns(at, 100.);
    chat.moved(before, 0.);
    assert!(near(chat.inside(COMMAND), 0.));
    chat.cx.simulate_keystrokes("escape");
    settle(chat.cx);
    chat.turns(at, 100.);
    assert!(near(chat.inside(COMMAND), 100.), "nothing covers it now");
}

#[gpui::test]
fn the_jump_button_and_the_session_card_pass_scroll_to_the_chat(cx: &mut TestAppContext) {
    let mut chat = Chat::with(ran(&lines(3)), cx);
    super::session_card::tests::give_project(&chat.shell, 0, chat.cx);
    chat.cx.simulate_resize(size(px(1440.), px(900.)));
    settle(chat.cx);
    for name in ["jump-to-newest", "session-card"] {
        let over = chat.cx.debug_bounds(name).expect(name).center();
        let before = chat.scrolled();
        chat.turns(over, -40.);
        chat.moved(before, -40.);
    }
}

#[gpui::test]
fn an_approval_below_the_chat_passes_on_what_it_has_no_room_for(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [16]);
    start_turn(&shell, 0, cx);
    let mut approval = sample_command("");
    approval.request = ApprovalRequest::FileChanges {
        changes: vec![FileChange {
            path: "long.rs".into(),
            kind: FileChangeKind::Add,
            diff: CappedText::new(&"line\n".repeat(80), 10_000),
        }],
        reason: None,
    };
    shell.update(cx, |shell, cx| {
        let turn = shell.thread_mut(0).and_then(Thread::last_turn);
        let parts = &mut turn.expect("the running turn").live.parts;
        parts.push(Part::Ask {
            approval,
            decided: None,
        });
        cx.notify();
    });
    settle(cx);
    let mut chat = Chat { shell, cx };
    let (at, before) = (chat.middle_of("approval-body"), chat.scrolled());
    chat.turns(at, 120.);
    assert!(near(chat.inside("approval-body"), 120.));
    chat.moved(before, 0.);
    chat.turns(at, -200.);
    assert!(near(chat.inside("approval-body"), 0.));
    chat.moved(before, -80.);
}
