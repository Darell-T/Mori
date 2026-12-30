use std::{path::PathBuf, time::Duration};

use gpui::{
    Context, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext, Window,
    point, px, size,
};
use kratos_api_client::Followed;
use kratos_protocol::{LiveUpdate, TurnId};

use super::{Overlay, Shell};
use crate::{
    agent::{Act, Turn},
    file_link::FileLink,
    live::{End, Part},
    provider::Model,
    saved::Saved,
    settings_page::Section,
    side_panel::PanelTab,
    threads::{Entry, Place, ProjectPlace, Thread, ThreadId, WorkspaceTarget},
    wallpaper::{Chosen, InChats, WallpaperSettings, WallpaperSlider},
};

const REPLY: &str = "I moved the **resize handler** into `panes.rs`, so the sidebar and the \
terminal now share one drag state. The old copy in `sidebar.rs` is gone.\n\n\
- `resize_pane` clamps the width before it saves\n\
- the terminal keeps its height when the window shrinks\n\
- *nothing* else reads the old field\n\n\
```rust\n\
fn resize_pane(&mut self, position: Point<Pixels>) {\n    \
    let width = f32::from(position.x).clamp(MIN_WIDTH, MAX_WIDTH);\n    \
    if width != self.width {\n        \
        self.width = width;\n    \
    }\n\
}\n\
```\n\n\
| Check | Result |\n| --- | --- |\n| unit tests | 212 passed |\n| clippy | clean |\n\n\
Run `cargo test -p kratos-app` to see it. The next step is the [title bar](https://example.com).";

const GLIDE_FRAMES: usize = 45;
const GLIDE_FRAME: Duration = Duration::from_millis(12);

pub(super) fn thread_with(id: ThreadId, messages: usize) -> Thread {
    let mut thread = Thread::new(id, format!("Thread {id}").into(), Model::default());
    for number in 0..messages / 2 {
        thread.entries.push(Entry::You {
            text: format!(
                "Message {number}: move the resize handler and check nothing else uses it."
            )
            .into(),
            files: Vec::new(),
        });
        let mut turn = Turn::live();
        turn.live.parts = vec![
            Part::Command {
                id: format!("command-{number}"),
                command: "cargo test -p kratos-app".into(),
                purpose: kratos_protocol::CommandPurpose::Run,
                output: "212 passed".into(),
                exit_code: Some(0),
                state: crate::live::StepState::Done,
            },
            Part::Reply {
                id: format!("reply-{number}"),
                text: format!("Reply {number}. {REPLY}"),
            },
        ];
        turn.live.end = Some(End::Done);
        thread.entries.push(Entry::Agent(turn));
    }
    thread
}

pub(super) fn word(item: &str, text: &str) -> Followed {
    Followed::Live(LiveUpdate::ReplyDelta {
        turn_id: TurnId::new("turn".into()),
        item_id: item.into(),
        delta: text.into(),
    })
}

fn shell(window: &mut Window, cx: &mut Context<Shell>) -> Shell {
    Shell::new(
        super::RunMode::Test,
        Chosen::None,
        PathBuf::new(),
        (Saved::default(), None),
        window,
        cx,
    )
}

pub(super) fn open_threads(
    cx: &mut TestAppContext,
    lengths: impl IntoIterator<Item = usize>,
) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(gpui_base::init);
    cx.update(crate::keys::bind);
    let (shell, cx) = super::root::open_shell(cx, shell);
    cx.simulate_resize(size(px(1440.), px(900.)));
    shell.update(cx, |shell, _| {
        for messages in lengths {
            let id = shell.threads.new_id();
            shell.threads.add_last(thread_with(id, messages));
        }
    });
    open(&shell, 0, cx);
    (shell, cx)
}

pub(super) fn open(shell: &Entity<Shell>, id: ThreadId, cx: &mut VisualTestContext) {
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Thread(id), window, cx);
    });
    settle(cx);
}

pub(super) fn settle(cx: &mut VisualTestContext) {
    let mut quiet = 0;
    let mut stepped = 0;
    for _ in 0..GLIDE_FRAMES {
        crate::motion::clear_moving();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.executor().advance_clock(GLIDE_FRAME);
        cx.run_until_parked();
        crate::motion::advance(GLIDE_FRAME);
        stepped += 1;
        if crate::motion::was_moving() {
            quiet = 0;
        } else {
            quiet += 1;
            if quiet >= 2 {
                break;
            }
        }
    }
    if stepped < GLIDE_FRAMES {
        let remaining = GLIDE_FRAME * (GLIDE_FRAMES - stepped) as u32;
        cx.executor().advance_clock(remaining);
        cx.run_until_parked();
        crate::motion::advance(remaining);
    }
}

fn shown(messages: usize, cx: &mut VisualTestContext) -> Vec<(usize, Pixels)> {
    (0..messages)
        .filter_map(|entry| {
            let bounds = cx.debug_bounds(format!("entry-{entry}").leak())?;
            (bounds.bottom() > px(0.)).then_some((entry, bounds.top()))
        })
        .collect()
}

fn drawn_entries(messages: usize, cx: &mut VisualTestContext) -> Vec<(usize, Pixels)> {
    (0..messages)
        .filter_map(|entry| {
            let bounds = cx.debug_bounds(format!("entry-{entry}").leak())?;
            Some((entry, bounds.top()))
        })
        .collect()
}

fn same_place(top: Pixels, expected: Pixels) -> bool {
    f32::from(top - expected).abs() <= 1.
}

fn same_places(tops: &[(usize, Pixels)], expected: &[(usize, Pixels)]) -> bool {
    tops.len() == expected.len()
        && tops
            .iter()
            .zip(expected)
            .all(|(top, expected)| top.0 == expected.0 && same_place(top.1, expected.1))
}

pub(super) fn wheel_at(position: Point<Pixels>, distance: f32, cx: &mut VisualTestContext) {
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(distance))),
        ..Default::default()
    });
}

pub(super) fn scroll_at(position: Point<Pixels>, distance: f32, cx: &mut VisualTestContext) {
    wheel_at(position, distance, cx);
    settle(cx);
}

fn scroll(distance: f32, cx: &mut VisualTestContext) {
    scroll_at(point(px(800.), px(300.)), distance, cx);
}

#[gpui::test]
fn switching_threads_keeps_each_threads_scroll_position(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30, 30]);
    let newest = shown(30, cx);
    scroll(900., cx);
    let scrolled_up = shown(30, cx);
    assert!(
        !same_places(&scrolled_up, &newest),
        "the wheel moved the first thread"
    );
    open(&shell, 1, cx);
    assert!(
        same_places(&shown(30, cx), &newest),
        "the second thread opens at its end"
    );
    open(&shell, 0, cx);
    assert!(same_places(&shown(30, cx), &scrolled_up));
}

fn stream(shell: &Entity<Shell>, id: ThreadId, words: usize, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        for _ in 0..words {
            shell.apply_live_events(id, vec![word("streaming", "another line\n\n")], cx);
        }
        cx.notify();
    });
    cx.run_until_parked();
}

pub(super) fn start_turn(shell: &Entity<Shell>, id: ThreadId, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, _| start_turn_in(shell, id));
}

pub(super) fn start_turn_in(shell: &mut Shell, id: ThreadId) {
    let thread = shell.thread_mut(id).expect("the thread exists");
    thread.entries.push(Entry::Agent(Turn::live()));
}

fn entry_top(entry: usize, cx: &mut VisualTestContext) -> Pixels {
    cx.debug_bounds(format!("entry-{entry}").leak())
        .expect("the message is laid out")
        .top()
}

#[gpui::test]
fn new_words_move_the_chat_only_while_the_reader_is_at_the_bottom(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    start_turn(&shell, 0, cx);
    stream(&shell, 0, 5, cx);
    let before = entry_top(28, cx);
    stream(&shell, 0, 5, cx);
    assert!(entry_top(28, cx) < before, "the chat follows the new words");
    scroll(600., cx);
    let reading = entry_top(28, cx);
    stream(&shell, 0, 5, cx);
    assert_eq!(
        entry_top(28, cx),
        reading,
        "the reader stays where they are"
    );
}

#[gpui::test]
fn opening_the_side_panel_keeps_the_newest_message_in_view(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [12]);
    let newest_bottom = |cx: &mut VisualTestContext| {
        cx.debug_bounds("entry-11")
            .expect("the newest message")
            .bottom()
    };
    let before = newest_bottom(cx);
    shell.update(cx, |shell, cx| {
        shell.show_tab(crate::side_panel::PanelTab::Files);
        cx.notify();
    });
    settle(cx);
    let after = newest_bottom(cx);
    assert!(same_place(after, before), "{after:?} instead of {before:?}");
}

#[gpui::test]
fn scrolling_up_during_a_run_shows_jump_to_newest(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [30]);
    start_turn(&shell, 0, cx);
    stream(&shell, 0, 5, cx);
    assert!(cx.debug_bounds("jump-to-newest").is_none());
    scroll(600., cx);
    assert!(cx.debug_bounds("jump-to-newest").is_some());
}

#[gpui::test]
fn jump_to_newest_scrolls_to_the_end_and_hides_itself(cx: &mut TestAppContext) {
    let (_, cx) = open_threads(cx, [30]);
    let newest = entry_top(29, cx);
    scroll(600., cx);
    let button = cx.debug_bounds("jump-to-newest").expect("the button shows");
    cx.simulate_click(button.center(), Modifiers::none());
    settle(cx);
    assert!(same_place(entry_top(29, cx), newest));
    assert!(cx.debug_bounds("jump-to-newest").is_none());
}

#[gpui::test]
fn there_is_one_dot_per_turn(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [12]);
    settle(cx);
    let dots = (0..12).filter(|entry| {
        cx.debug_bounds(format!("turn-mark-{entry}").leak())
            .is_some()
    });
    assert_eq!(dots.collect::<Vec<_>>(), [0, 2, 4, 6, 8, 10]);
}

#[gpui::test]
fn a_chat_with_two_messages_has_no_dots(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [2]);
    settle(cx);
    assert!(cx.debug_bounds("turn-mark-0").is_none());
}

fn chat_in_views(shell: &Entity<Shell>, views: f32, cx: &mut VisualTestContext) {
    let (view, content) = shell.read_with(cx, |shell, _| {
        let handle = &shell.current().expect("the thread").transcript.handle;
        let view = handle.bounds().size.height;
        (view, view + handle.max_offset().y)
    });
    let window = cx.update(|window, _| window.viewport_size());
    let around = window.height - view;
    cx.simulate_resize(size(window.width, around + content / views));
    settle(cx);
}

fn has_dots(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("turn-mark-0").is_some()
}

#[gpui::test]
fn dots_show_once_a_chat_is_twice_as_tall_as_its_view(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [6]);
    chat_in_views(&shell, 1.1, cx);
    assert!(!has_dots(cx), "it only just scrolls");
    chat_in_views(&shell, 1.8, cx);
    assert!(!has_dots(cx), "not twice as tall yet");
    chat_in_views(&shell, 2.2, cx);
    assert!(has_dots(cx));
    chat_in_views(&shell, 1.8, cx);
    assert!(has_dots(cx), "they stay until it drops under 1.5");
    chat_in_views(&shell, 1.3, cx);
    assert!(!has_dots(cx));
}

#[gpui::test]
fn dots_sit_at_the_left_and_never_near_the_text(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [12]);
    let view = shell.read_with(cx, |shell, _| {
        shell.current().expect("it").transcript.handle.bounds()
    });
    let panel_left = px(crate::sidebar::WIDTH);
    let dot = cx.debug_bounds("turn-mark-0").expect("the dot");
    assert!(same_place(dot.left() - px(1.), panel_left), "{dot:?}");
    let last = cx.debug_bounds("turn-mark-10").expect("the last dot");
    let middle = (dot.top() + last.bottom()) / 2.;
    assert!(same_place(middle, view.center().y), "{middle:?}");

    cx.simulate_resize(size(px(1000.), px(900.)));
    settle(cx);
    assert!(!has_dots(cx), "no room beside the text");
}

#[gpui::test]
fn the_preview_of_a_turn_opens_beside_the_dots(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [12]);
    let dot = cx.debug_bounds("turn-mark-0").expect("the dot");
    cx.simulate_mouse_move(dot.center(), None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_secs(1));
    settle(cx);
    let preview = cx.debug_bounds("turn-preview").expect("the preview");
    assert!(preview.left() >= dot.right(), "{preview:?} covers {dot:?}");
}

#[gpui::test]
fn settings_show_one_section_at_a_time_from_its_top(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.navigate_to(Place::Settings, window, cx);
        shell.show_section(Section::Appearance);
        shell.settings.scroll.jump_to(400.);
    });
    settle(cx);
    assert!(cx.debug_bounds("dither").is_some());
    let notices = cx.debug_bounds("section-Notices").expect("the section");
    cx.simulate_click(notices.center(), Modifiers::none());
    settle(cx);
    assert!(cx.debug_bounds("dither").is_none());
    let switch = cx.debug_bounds("needsYou").expect("the switch");
    assert!(switch.top() > px(40.) && switch.bottom() < px(400.));
}

#[gpui::test]
fn a_chat_shows_the_wallpaper_only_when_asked_to(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a temp folder");
    let picture = folder.path().join("wall.png");
    image::RgbaImage::from_pixel(64, 36, image::Rgba([40, 60, 120, 255]))
        .save(&picture)
        .expect("a picture");
    let (shell, cx) = open_threads(cx, [4]);
    let has_picture = |cx: &mut VisualTestContext| cx.debug_bounds("chat-picture").is_some();
    let show_settings = |cx: &mut VisualTestContext| {
        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Settings, window, cx);
            shell.show_section(Section::Appearance);
        });
        settle(cx);
    };
    show_settings(cx);
    assert!(cx.debug_bounds("wallpaper-in-chats").is_none());

    let loaded = crate::wallpaper::load(&picture).expect("it loads");
    shell.update(cx, |shell, _| shell.wallpaper.set_image(loaded, picture));
    open(&shell, 0, cx);
    assert!(has_picture(cx), "on by default once a picture is picked");

    show_settings(cx);
    let switch = cx.debug_bounds("wallpaper-in-chats").expect("the switch");
    shell.update(cx, |shell, cx| {
        let above = f32::from(switch.top()) - 300.;
        shell.settings.scroll.jump_to(above);
        cx.notify();
    });
    settle(cx);
    let switch = cx.debug_bounds("wallpaper-in-chats").expect("the switch");
    cx.simulate_click(switch.center(), Modifiers::none());
    assert!(!has_picture(cx), "settings keep their own background");
    open(&shell, 0, cx);
    assert!(!has_picture(cx), "off once switched off");
}

#[gpui::test]
fn every_wallpaper_setting_changes_the_picture_behind_a_chat(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a temp folder");
    let picture = folder.path().join("wall.png");
    image::RgbaImage::from_fn(64, 36, |x, y| {
        image::Rgba([x as u8 * 3, y as u8 * 6, 90, 255])
    })
    .save(&picture)
    .expect("a picture");
    let (shell, cx) = open_threads(cx, [4]);
    let loaded = crate::wallpaper::load(&picture).expect("it loads");
    let usual = WallpaperSettings {
        in_chats: InChats::Shown,
        ..WallpaperSettings::default()
    };
    shell.update(cx, |shell, _| shell.wallpaper.set_image(loaded, picture));
    let mut look = |settings: WallpaperSettings| {
        shell.update(cx, |shell, cx| {
            shell.wallpaper.settings = settings;
            cx.notify();
        });
        settle(cx);
        shell.read_with(cx, |shell, _| {
            let crate::wallpaper::Backdrop::Chat(behind) = &shell.backdrop else {
                panic!("the picture is behind the chat");
            };
            (behind.look(), shell.wallpaper.dim_in_chats())
        })
    };
    for slider in WallpaperSlider::ALL {
        let before = look(usual);
        assert_eq!(look(usual), before, "nothing changes by itself");
        let changed = slider.apply(usual, slider.range().min + slider.range().step);
        assert_ne!(look(changed), before, "{}", slider.label());
    }
    let before = look(usual);
    let plain = WallpaperSettings {
        dither: false,
        ..usual
    };
    assert_ne!(look(plain), before, "Dither");
}

#[gpui::test]
fn a_dot_jumps_to_its_turn(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [12]);
    settle(cx);
    let dot = cx.debug_bounds("turn-mark-4").expect("the dot");
    cx.simulate_click(dot.center(), gpui::Modifiers::none());
    settle(cx);
    let viewport = shell.read_with(cx, |shell, _| {
        shell
            .current()
            .expect("the thread")
            .transcript
            .handle
            .bounds()
    });
    let from_top = f32::from(entry_top(4, cx) - viewport.top());
    assert!(
        (19. ..=21.).contains(&from_top),
        "{from_top}px from the top"
    );
}

#[gpui::test]
fn a_very_long_chat_draws_only_what_is_near_the_screen(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [300]);
    let drawn = drawn_entries(300, cx);
    assert_eq!(drawn.last().map(|(entry, _)| *entry), Some(299));
    assert!(drawn.len() < 40, "{} messages are drawn", drawn.len());
    scroll(4000., cx);
    assert!(cx.debug_bounds("entry-299").is_none());
    let drawn = drawn_entries(300, cx);
    assert!(drawn.first().is_some_and(|(_, top)| *top < px(0.)));
    assert!(drawn.last().is_some_and(|(_, top)| *top > px(900.)));
}

#[gpui::test]
fn measuring_the_rest_of_a_long_chat_never_moves_what_you_read(cx: &mut TestAppContext) {
    let (_shell, cx) = open_threads(cx, [1600]);
    scroll(500., cx);
    let reading = shown(1600, cx);
    let (entry, before) = reading[reading.len() / 2];
    settle(cx);
    let after = entry_top(entry, cx);
    assert!(same_place(after, before), "{after:?} instead of {before:?}");
}

#[gpui::test]
fn a_dot_far_up_a_long_chat_jumps_to_its_turn(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [200]);
    settle(cx);
    let dots: Vec<usize> = (0..200)
        .filter(|entry| {
            cx.debug_bounds(format!("turn-mark-{entry}").leak())
                .is_some()
        })
        .collect();
    assert!(dots.len() <= 60, "{} dots", dots.len());
    let entry = dots[3];
    let dot = cx
        .debug_bounds(format!("turn-mark-{entry}").leak())
        .expect("the dot");
    cx.simulate_click(dot.center(), Modifiers::none());
    settle(cx);
    let viewport = shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the thread");
        thread.transcript.handle.bounds()
    });
    let from_top = f32::from(entry_top(entry, cx) - viewport.top());
    assert!((19. ..=21.).contains(&from_top), "{from_top}px");
}

#[gpui::test]
fn the_new_since_line_sits_above_the_first_unseen_message(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [4, 2]);
    assert!(
        cx.debug_bounds("new-since").is_none(),
        "a first visit has no line"
    );
    open(&shell, 1, cx);
    start_turn(&shell, 0, cx);
    open(&shell, 0, cx);
    let line = cx.debug_bounds("new-since").expect("the line shows");
    assert!(line.top() >= entry_top(4, cx) && line.top() > entry_top(3, cx));
    open(&shell, 1, cx);
    open(&shell, 0, cx);
    assert!(
        cx.debug_bounds("new-since").is_none(),
        "it was seen last time"
    );
}

#[gpui::test]
fn a_draft_stays_with_its_thread_after_switching(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2, 2]);
    cx.simulate_input("half a thought");
    shell.update(cx, |shell, cx| {
        shell.take_paths(&[PathBuf::from("notes.md")], cx)
    });
    let composer = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            let text = shell.active_input().read(cx).value().to_string();
            (text, shell.attached_files().len())
        })
    };
    open(&shell, 1, cx);
    assert_eq!(composer(&shell, cx), (String::new(), 0));
    cx.simulate_input("another");
    open(&shell, 0, cx);
    assert_eq!(composer(&shell, cx), ("half a thought".to_owned(), 1));
    open(&shell, 1, cx);
    assert_eq!(composer(&shell, cx), ("another".to_owned(), 0));
}

#[gpui::test]
fn the_panels_use_the_open_threads_worktree(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a temp folder");
    let worktree = folder.path().join("worktree");
    std::fs::create_dir(&worktree).expect("the worktree folder");
    std::fs::write(worktree.join("only-here.rs"), "").expect("a file");
    let (shell, cx) = open_threads(cx, [2, 2]);
    shell.update(cx, |shell, _| {
        shell.thread_mut(1).expect("the thread").workspace = WorkspaceTarget::Project {
            name: "Kratos".into(),
            folder: folder.path().to_path_buf(),
            place: ProjectPlace::ExistingWorktree {
                path: worktree.clone(),
                label: "side-work".into(),
            },
        };
    });
    open(&shell, 1, cx);
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.panes.folder, worktree);
        let names: Vec<_> = shell.tree.rows().into_iter().map(|row| row.name).collect();
        assert_eq!(names, ["only-here.rs"]);
    });
    open(&shell, 0, cx);
    shell.read_with(cx, |shell, _| assert_ne!(shell.panes.folder, worktree));
}

#[gpui::test]
fn right_clicking_a_sidebar_row_opens_its_menu(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [2, 2]);
    let row = cx.debug_bounds("thread-1").expect("the row shows");
    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::none());
    shell.read_with(cx, |shell, _| {
        assert!(matches!(shell.overlay, Overlay::ThreadMenu(1)));
    });
}

#[gpui::test]
fn a_file_link_opens_the_side_panel_at_its_line(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a temp folder");
    std::fs::write(
        folder.path().join("notes.md"),
        "line\n".repeat(40) + "first\n  last\n",
    )
    .expect("a file");
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.thread_mut(0).expect("the thread").workspace = WorkspaceTarget::Project {
            name: "Kratos".into(),
            folder: folder.path().to_path_buf(),
            place: ProjectPlace::LocalCheckout,
        };
        shell.sync_panes_folder(window, cx);
        let link = FileLink::find("notes.md:30", folder.path()).expect("a link");
        let id = shell.current().expect("the current thread").id;
        shell.act_in_thread(id, (0, Act::OpenLink(link)), window, cx);
        assert!(shell.panes.dock.is_panel_open());
        assert_eq!(
            shell.panes.files.get("notes.md").map(|doc| doc.view.line()),
            Some(30)
        );
        let action = Act::OpenSnippet {
            link: FileLink::find("notes.md:30", folder.path()).unwrap(),
            snippet: " first\nlast".into(),
        };
        shell.act_in_thread(id, (0, action), window, cx);
        assert_eq!(shell.panes.files["notes.md"].view.line(), 41);
    });
}

#[gpui::test]
fn a_panel_over_the_whole_chat_leaves_none_of_it_showing(cx: &mut TestAppContext) {
    let (shell, cx) = open_threads(cx, [12]);
    cx.simulate_resize(size(px(980.), px(900.)));
    settle(cx);
    assert!(cx.debug_bounds("entry-11").is_some());

    shell.update(cx, |shell, cx| {
        shell.show_tab(crate::side_panel::PanelTab::Files);
        cx.notify();
    });
    settle(cx);
    settle(cx);
    assert!(cx.debug_bounds("turn-mark-0").is_none());
    assert!(cx.debug_bounds("entry-11").is_none());

    cx.simulate_keystrokes("escape");
    settle(cx);
    settle(cx);
    assert!(cx.debug_bounds("entry-11").is_some());
}

fn click_within_one_frame(selector: &'static str, cx: &mut VisualTestContext) {
    let line = cx.debug_bounds(selector).expect("it is drawn");
    let position = line.origin + point(px(40.), line.size.height / 2.);
    let modifiers = Modifiers::default();
    cx.update(|window, cx| {
        let moves = MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        };
        window.dispatch_event(PlatformInput::MouseMove(moves), cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(PlatformInput::MouseDown(down), cx);
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
    });
    cx.run_until_parked();
}

pub(super) fn say(shell: &Entity<Shell>, part: Part, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        let turn = shell.thread_mut(0).and_then(Thread::last_turn);
        turn.expect("a turn").live.parts = vec![part];
        cx.notify();
    });
    settle(cx);
}

#[gpui::test]
fn links_answer_a_press_and_release_within_one_frame(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a temp folder");
    std::fs::write(folder.path().join("notes.md"), "line\n".repeat(40)).expect("a file");
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.thread_mut(0).expect("the thread").workspace = WorkspaceTarget::Project {
            name: "Kratos".into(),
            folder: folder.path().to_path_buf(),
            place: ProjectPlace::LocalCheckout,
        };
        shell.sync_panes_folder(window, cx);
    });
    let reply = |text: &str| Part::Reply {
        id: "r".into(),
        text: text.into(),
    };

    say(&shell, reply("[the whole site](https://example.com/)"), cx);
    click_within_one_frame("links", cx);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/"));

    say(&shell, reply("[the notes](notes.md:30)"), cx);
    click_within_one_frame("links", cx);
    let line = shell.read_with(cx, |shell, _| {
        shell.panes.files.get("notes.md").map(|doc| doc.view.line())
    });
    assert_eq!(line, Some(30));

    let plan = Part::Plan {
        id: "p".into(),
        plan: Box::new(crate::plan::Proposal::read(
            "# Keep widths\n\n1. Do it".into(),
        )),
        stage: crate::plan::PlanStage::Proposed,
    };
    say(&shell, plan, cx);
    click_within_one_frame("plan-link", cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.panes.panel.shows(PanelTab::Plan));
    });
}

#[gpui::test]
fn resting_on_a_file_link_peeks_into_the_file(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a temp folder");
    std::fs::write(folder.path().join("notes.md"), "line\n".repeat(40)).expect("a file");
    let (shell, cx) = open_threads(cx, [2]);
    shell.update_in(cx, |shell, window, cx| {
        shell.thread_mut(0).expect("the thread").workspace = WorkspaceTarget::Project {
            name: "Kratos".into(),
            folder: folder.path().to_path_buf(),
            place: ProjectPlace::LocalCheckout,
        };
        shell.sync_panes_folder(window, cx);
    });
    let reply = Part::Reply {
        id: "r".into(),
        text: "[the notes](notes.md:30)".into(),
    };
    say(&shell, reply, cx);
    settle(cx);
    let wait = |milliseconds: u64, cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(milliseconds));
        cx.run_until_parked();
    };
    let point_at = |place: Point<Pixels>, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(place, None, Modifiers::none());
        cx.run_until_parked();
    };
    let words = cx.debug_bounds("links").expect("the link");
    let link = point(words.left() + px(60.), words.top() + px(8.));
    let away = point(words.left() + px(60.), words.bottom() + px(200.));

    point_at(link, cx);
    wait(200, cx);
    assert!(cx.debug_bounds("file-peek").is_none(), "you only passed by");
    point_at(away, cx);
    wait(300, cx);
    assert!(cx.debug_bounds("file-peek").is_none());

    point_at(link, cx);
    wait(260, cx);
    let card = cx.debug_bounds("file-peek").expect("a look inside");
    assert!(!card.contains(&link), "it covers no part of the link");
    assert!(
        cx.debug_bounds("file-peek-line").is_some(),
        "line 30 is lit"
    );
    point_at(away, cx);
    assert!(cx.debug_bounds("file-peek").is_none());

    point_at(link, cx);
    wait(260, cx);
    assert!(cx.debug_bounds("file-peek").is_some());
    cx.simulate_click(link, Modifiers::none());
    settle(cx);
    assert!(cx.debug_bounds("file-peek").is_none());
    shell.read_with(cx, |shell, _| {
        let tab = shell.panes.panel.current().map(|slot| slot.first());
        assert!(tab.is_some_and(crate::side_panel::PanelTab::is_preview));
    });
}

fn chat_offset(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Pixels {
    shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the thread");
        thread.transcript.handle.offset().y
    })
}

#[gpui::test]
fn the_wheel_moves_the_chat_from_both_margins(cx: &mut TestAppContext) {
    let _clock = crate::motion::hold_clock();
    let (shell, cx) = open_threads(cx, [30]);
    cx.simulate_resize(size(px(1400.), px(800.)));
    settle(cx);
    let view = shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the thread");
        thread.transcript.handle.bounds()
    });
    let message = cx.debug_bounds("entry-29").expect("the newest message");
    let left = point(view.left() + px(40.), view.center().y);
    let right = point(view.right() - px(40.), view.center().y);
    assert!(left.x < message.left() && right.x > message.right());
    for margin in [left, right] {
        let before = chat_offset(&shell, cx);
        scroll_at(margin, 200., cx);
        assert!(
            chat_offset(&shell, cx) > before,
            "nothing moved at {margin:?}"
        );
    }
}

#[gpui::test]
fn the_messages_stay_above_the_message_box_when_the_card_goes(cx: &mut TestAppContext) {
    let _clock = crate::motion::hold_clock();
    let (shell, cx) = open_threads(cx, [30]);
    cx.simulate_resize(size(px(1360.), px(1000.)));
    super::session_card::tests::give_project(&shell, 0, cx);
    settle(cx);
    let centre = |cx: &mut VisualTestContext| {
        let message = cx.debug_bounds("entry-29").expect("the newest message");
        let composer = cx.debug_bounds("reply-tray").expect("the message box");
        assert!(same_place(message.center().x, composer.center().x));
        message.center().x
    };
    let beside_the_card = centre(cx);
    let track = cx.debug_bounds("chat-scrollbar").expect("the scrollbar");
    shell.update_in(cx, |shell, window, cx| {
        shell.toggle_session_card(window, cx)
    });
    settle(cx);
    assert!(cx.debug_bounds("session-card").is_none());
    assert!(
        centre(cx) > beside_the_card,
        "it takes the room the card had"
    );
    assert_eq!(cx.debug_bounds("chat-scrollbar"), Some(track));
}

#[gpui::test]
fn pressing_and_dragging_the_scrollbar_moves_the_chat(cx: &mut TestAppContext) {
    let _clock = crate::motion::hold_clock();
    let (shell, cx) = open_threads(cx, [30]);
    let track = cx.debug_bounds("chat-scrollbar").expect("the scrollbar");
    let at = |ratio: f32| point(track.center().x, track.top() + track.size.height * ratio);
    let newest = chat_offset(&shell, cx);
    cx.simulate_click(at(0.1), Modifiers::none());
    settle(cx);
    let near_the_top = chat_offset(&shell, cx);
    assert!(near_the_top > newest, "the press jumps up");

    cx.simulate_mouse_down(at(0.1), MouseButton::Left, Modifiers::none());
    settle(cx);
    assert!(same_place(chat_offset(&shell, cx), near_the_top));
    cx.simulate_mouse_move(at(0.5), MouseButton::Left, Modifiers::none());
    settle(cx);
    let dragged = chat_offset(&shell, cx);
    assert!(dragged < near_the_top, "the drag goes back down");
    let beside = at(1.2) - point(px(300.), px(0.));
    cx.simulate_mouse_move(beside, MouseButton::Left, Modifiers::none());
    settle(cx);
    assert!(
        chat_offset(&shell, cx) < dragged,
        "the drag leaves the track"
    );
    shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the thread");
        assert!(thread.transcript.is_resting_at_end());
    });

    cx.simulate_mouse_up(beside, MouseButton::Left, Modifiers::none());
    let released = chat_offset(&shell, cx);
    cx.simulate_mouse_move(at(0.1), None, Modifiers::none());
    settle(cx);
    assert_eq!(chat_offset(&shell, cx), released);
}

#[gpui::test]
fn a_press_on_the_scrollbar_stops_a_glide(cx: &mut TestAppContext) {
    let _clock = crate::motion::hold_clock();
    let (shell, cx) = open_threads(cx, [30]);
    let track = cx.debug_bounds("chat-scrollbar").expect("the scrollbar");
    shell.update(cx, |shell, cx| {
        shell.jump_to_turn(0, 0);
        cx.notify();
    });
    cx.simulate_click(track.center(), Modifiers::none());
    let pressed = chat_offset(&shell, cx);
    shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the thread");
        assert!(!thread.transcript.is_moving());
    });
    assert!(pressed < px(0.), "the glide to the top is over");
}

#[gpui::test]
fn a_chat_that_fits_ignores_its_scrollbar(cx: &mut TestAppContext) {
    let _clock = crate::motion::hold_clock();
    let (shell, cx) = open_threads(cx, [2]);
    cx.simulate_resize(size(px(1440.), px(2000.)));
    settle(cx);
    let before = chat_offset(&shell, cx);
    let most = shell.read_with(cx, |shell, _| {
        let thread = shell.current().expect("the thread");
        thread.transcript.handle.max_offset().y
    });
    assert!(most <= px(1.), "{most:?}");
    let track = cx.debug_bounds("chat-scrollbar").expect("its place");
    cx.simulate_click(track.center(), Modifiers::none());
    settle(cx);
    assert_eq!(chat_offset(&shell, cx), before);
}
