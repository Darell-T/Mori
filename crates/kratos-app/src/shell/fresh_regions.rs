use std::time::Duration;

use gpui::{
    Entity, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext, WindowVisibility,
    point, px, size,
};

use super::{
    Shell,
    long_thread::{open_threads, settle, start_turn, word},
};
use crate::{
    lift::in_tests::{KeepingPictures, keep_pictures},
    motion,
    perf::{Counted, Counts, work_done_by},
    side_panel::PanelTab,
    threads::Place,
};

const LONGEST_FADE: Duration = Duration::from_millis(450);
const REGIONS_OF_A_CHAT: [Counted; 5] = [
    Counted::TitleBarRender,
    Counted::SidebarRender,
    Counted::ScreenRender,
    Counted::ComposerRender,
    Counted::SessionCardRender,
];

fn kept(cx: &mut VisualTestContext) -> KeepingPictures {
    let keeping = keep_pictures();
    cx.update(|window, _| window.refresh());
    settle(cx);
    keeping
}

fn changed(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    act: impl FnOnce(&mut Shell),
) -> Counts {
    work_done_by(|| {
        shell.update(cx, |shell, cx| {
            act(shell);
            cx.notify();
        });
        cx.run_until_parked();
    })
}

fn works(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = open_threads(cx, [30, 4]);
    start_turn(&shell, 0, cx);
    say(&shell, "Reading the panes.", cx);
    settle(cx);
    (shell, cx)
}

fn say(shell: &Entity<Shell>, words: &str, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        shell.apply_live_events(0, vec![word("streaming", words)], cx);
        cx.notify();
    });
    cx.run_until_parked();
}

fn let_fades_end(cx: &mut VisualTestContext) {
    std::thread::sleep(LONGEST_FADE);
    settle(cx);
}

fn a_beat(cx: &mut VisualTestContext) -> Counts {
    work_done_by(|| motion::let_a_beat_pass(cx))
}

fn drew(counts: &Counts, regions: &[Counted]) {
    for region in regions {
        assert!(counts.of(*region) > 0, "{region:?} still shows what it was");
    }
}

fn assert_only_animations(tick: &Counts) {
    for counted in [Counted::ShellRender, Counted::TranscriptRender]
        .into_iter()
        .chain(REGIONS_OF_A_CHAT)
        .chain([Counted::ColumnRender, Counted::BackdropRender])
    {
        assert_eq!(tick.of(counted), 0, "{counted:?} on a tick");
    }
}

#[gpui::test]
fn a_live_line_tick_draws_only_the_live_line(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (_shell, cx) = works(cx);
    let _kept = kept(cx);
    let_fades_end(cx);
    for _ in 0..5 {
        let tick = a_beat(cx);
        tick.report("one live-line animation tick");
        assert_eq!(tick.of(Counted::LiveLineRender), 1, "the live line moves");
        assert_only_animations(&tick);
    }
}

#[gpui::test]
fn a_thinking_note_moves_in_the_chat_without_drawing_the_chat(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (shell, cx) = open_threads(cx, [30, 4]);
    start_turn(&shell, 0, cx);
    let _kept = kept(cx);
    changed(&shell, cx, |_| {});
    let_fades_end(cx);
    assert!(cx.debug_bounds("thinking").is_some());
    for _ in 0..5 {
        let tick = a_beat(cx);
        tick.report("one tick of the thinking note");
        assert_eq!(tick.of(Counted::LiveLineRender), 1);
        assert_eq!(tick.of(Counted::ShimmerShaped), 0);
        assert_only_animations(&tick);
    }
}

#[gpui::test]
fn a_hidden_window_rests_and_moves_again_once_you_see_it(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (_shell, cx) = works(cx);
    let _kept = kept(cx);
    let_fades_end(cx);
    cx.simulate_visibility(WindowVisibility::Hidden);
    let_fades_end(cx);
    for _ in 0..5 {
        assert_eq!(a_beat(cx), Counts::default(), "nobody sees it");
    }
    let seen = work_done_by(|| {
        cx.simulate_visibility(WindowVisibility::Visible);
        cx.run_until_parked();
    });
    assert!(seen.of(Counted::LiveLineRender) > 0, "it moves right away");
    let_fades_end(cx);
    assert_eq!(a_beat(cx).of(Counted::LiveLineRender), 1, "and keeps on");
}

#[gpui::test]
fn a_chat_you_switch_to_is_drawn_everywhere(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30, 4]);
    super::session_card::tests::give_project(&shell, 0, cx);
    super::session_card::tests::give_project(&shell, 1, cx);
    let _kept = kept(cx);
    let switched = work_done_by(|| {
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(1), window, cx);
        });
        cx.run_until_parked();
    });
    drew(&switched, &REGIONS_OF_A_CHAT);
    assert!(cx.debug_bounds("entry-3").is_some(), "the short chat");
    assert!(cx.debug_bounds("entry-29").is_none(), "not the long one");
}

#[gpui::test]
fn the_sidebar_and_the_side_panel_open_and_close_at_once(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    let _kept = kept(cx);
    let closed = changed(&shell, cx, |shell| shell.sidebar.toggle());
    drew(&closed, &[Counted::TitleBarRender, Counted::ScreenRender]);
    settle(cx);
    drew(
        &changed(&shell, cx, |shell| shell.sidebar.toggle()),
        &[Counted::SidebarRender, Counted::TitleBarRender],
    );
    settle(cx);
    let _clock = motion::hold_clock();
    let opened = work_done_by(|| {
        shell.update(cx, |shell, cx| {
            shell.show_tab(PanelTab::Files);
            cx.notify();
        });
        motion::advance(Duration::from_millis(16));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    });
    drew(&opened, &[Counted::ColumnRender, Counted::TitleBarRender]);
    settle(cx);
    let split = changed(&shell, cx, |shell| shell.show_tab(PanelTab::Changes));
    drew(&split, &[Counted::ColumnRender]);
    assert!(cx.debug_bounds("side-panel").is_some());
}

#[gpui::test]
fn the_message_box_comes_back_after_the_panel_covered_it(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    let _kept = kept(cx);
    changed(&shell, cx, |shell| {
        shell.show_tab(PanelTab::Files);
        shell.panes.dock.toggle_panel_full();
    });
    settle(cx);
    settle(cx);
    let back = changed(&shell, cx, |shell| shell.panes.dock.toggle_panel_full());
    drew(&back, &[Counted::ScreenRender, Counted::ComposerRender]);
    assert!(cx.debug_bounds("message-text").is_some());
    assert!(cx.debug_bounds("entry-29").is_some());
}

#[gpui::test]
fn a_new_theme_and_text_size_reach_every_region(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    changed(&shell, cx, |shell| shell.show_tab(PanelTab::Files));
    let _kept = kept(cx);
    let themed = work_done_by(|| {
        shell.update_in(cx, |shell, window, cx| shell.apply_theme(window, cx));
        cx.run_until_parked();
    });
    drew(&themed, &[Counted::ShellRender, Counted::ColumnRender]);
    drew(&themed, &REGIONS_OF_A_CHAT[..4]);
}

#[gpui::test]
fn a_wallpaper_shows_as_soon_as_it_is_picked(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    let _kept = kept(cx);
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("dunes.png");
    image::RgbaImage::new(8, 8).save(&path).expect("a picture");
    let picked = changed(&shell, cx, |shell| {
        let image = crate::wallpaper::load(&path).expect("the picture");
        shell.wallpaper.set_image(image, path.clone());
        shell.wallpaper.settings.in_chats = crate::wallpaper::InChats::Shown;
    });
    drew(&picked, &[Counted::BackdropRender, Counted::ScreenRender]);
    assert!(cx.debug_bounds("chat-picture").is_some());
}

#[gpui::test]
fn typing_grows_the_message_box_and_shrinks_the_chat(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    let _kept = kept(cx);
    shell.update_in(cx, |shell, window, cx| {
        let reply = shell.reply.clone();
        reply.update(cx, |reply, cx| crate::text_box::type_in(reply, window, cx));
    });
    settle(cx);
    let typed = work_done_by(|| cx.simulate_input("a"));
    drew(&typed, &[Counted::ComposerRender]);
    let one_line = cx.debug_bounds("reply-field").expect("the message box");
    cx.simulate_input(&"many words that need several lines ".repeat(8));
    let several = cx.debug_bounds("reply-field").expect("the message box");
    assert!(several.size.height > one_line.size.height);
    assert_eq!(several.bottom(), one_line.bottom(), "it grows upward");
}

#[gpui::test]
fn a_message_box_that_grew_still_shows_every_change(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (shell, cx) = open_threads(cx, [30]);
    let _kept = kept(cx);
    start_turn(&shell, 0, cx);
    let grew = changed(&shell, cx, |_| {});
    drew(&grew, &[Counted::ComposerRender]);
    for _ in 0..3 {
        shell.update(cx, |_, cx| cx.emit(super::regions::Region::TitleBar));
        cx.run_until_parked();
    }
    drew(&changed(&shell, cx, |_| {}), &REGIONS_OF_A_CHAT[..4]);
    let_fades_end(cx);
    assert_eq!(a_beat(cx).of(Counted::LiveLineRender), 1);
}

#[gpui::test]
fn words_the_agent_says_show_at_once(cx: &mut TestAppContext) {
    let (shell, cx) = works(cx);
    let _kept = kept(cx);
    let said = work_done_by(|| say(&shell, "\n\nAnd the sidebar.", cx));
    drew(&said, &[Counted::ScreenRender, Counted::TranscriptRender]);
}

#[gpui::test]
fn a_smaller_window_moves_every_region(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [30]);
    let _kept = kept(cx);
    let resized = work_done_by(|| {
        cx.simulate_resize(size(px(1100.), px(700.)));
        cx.run_until_parked();
    });
    drew(&resized, &REGIONS_OF_A_CHAT[..4]);
    let field = cx.debug_bounds("reply-field").expect("the message box");
    assert!(field.right() < px(1100.) && field.bottom() < px(700.));
}

#[gpui::test]
fn the_chat_follows_the_session_card_as_it_leaves(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (shell, cx) = open_threads(cx, [30]);
    cx.simulate_resize(size(px(1360.), px(1000.)));
    super::session_card::tests::give_project(&shell, 0, cx);
    settle(cx);
    let _kept = kept(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.toggle_session_card(window, cx)
    });
    cx.run_until_parked();
    for passed in [60, 500] {
        let leaving = work_done_by(|| {
            motion::advance(Duration::from_millis(passed));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        });
        drew(&leaving, &[Counted::ScreenRender, Counted::ComposerRender]);
    }
}

#[gpui::test]
fn scrolling_a_chat_draws_the_chat_alone(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    let (_shell, cx) = open_threads(cx, [30]);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let _kept = kept(cx);
    let scrolled = work_done_by(|| {
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(800.), px(300.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(600.))),
            ..Default::default()
        });
        motion::advance(Duration::from_millis(8));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    });
    drew(&scrolled, &[Counted::TranscriptRender]);
    assert_eq!(scrolled.of(Counted::ShellRender), 0);
    assert_eq!(scrolled.of(Counted::SidebarRender), 0);
    assert_eq!(scrolled.of(Counted::ComposerRender), 0);
}

#[gpui::test]
fn an_open_terminal_is_read_only_when_it_changes(cx: &mut TestAppContext) {
    let _clock = motion::hold_clock();
    cx.executor().allow_parking();
    let (shell, cx) = works(cx);
    shell.update_in(cx, |shell, window, cx| shell.toggle_terminal(window, cx));
    settle(cx);
    let _kept = kept(cx);
    shell.read_with(cx, |shell, _| assert!(shell.panes.dock.is_terminal_open()));
    let terminal = shell.read_with(cx, |shell, _| shell.panes.terminal.clone());
    terminal.update(cx, |terminal, _| terminal.stop_listening());
    let_fades_end(cx);
    for _ in 0..5 {
        let tick = a_beat(cx);
        assert_eq!(tick.of(Counted::LiveLineRender), 1);
        assert_eq!(tick.of(Counted::TerminalRender), 0);
        assert_eq!(tick.of(Counted::TerminalRead), 0);
        assert_only_animations(&tick);
    }
    let printed = work_done_by(|| {
        terminal.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    });
    assert_eq!(printed.of(Counted::TerminalRead), 1);
    assert_only_animations(&printed);
}
