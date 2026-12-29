use std::{
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AnyWindowHandle, App, AppContext as _, Entity, HeadlessAppContext, PlatformInput, ScrollDelta,
    ScrollWheelEvent, Window, point, px, size,
};
use serde_json::{Value, json};

use super::{LONG_CHAT, long_turn};
use crate::{
    assets::{self, Assets},
    motion,
    perf::{Counted, work_done_by},
    saved::Saved,
    shell::{
        Root, RunMode, Shell,
        long_thread::{start_turn_in, thread_with, word},
    },
    side_panel::PanelTab,
    threads::{Place, ThreadId},
    wallpaper::{self, Chosen, InChats, WallpaperSettings},
};

const FRAME_AT_120: Duration = Duration::from_micros(8_333);
const FRAME_AT_60: Duration = Duration::from_micros(16_667);
const WINDOW: (f32, f32) = (1440., 900.);
const SCROLL_FRAMES: usize = 400;
const STREAM_FRAMES: usize = 200;
const CHATS: usize = 40;
const MOST_SETTLING_FRAMES: usize = 60;
const PANEL_SLIDES: usize = 16;
const WALLPAPER: (u32, u32) = (3840, 2160);
const WALLPAPER_RESIZES: usize = 24;
const SOAK_ROUNDS: usize = 40;
const SOAK_CHAT: usize = 100;
const SOAK_FRAMES: usize = 30;
const MIB: f64 = 1024. * 1024.;

struct Stage {
    shell: Entity<Shell>,
    window: AnyWindowHandle,
    cx: HeadlessAppContext,
}

impl Stage {
    fn new() -> Self {
        let text = gpui_platform::current_platform(false).text_system();
        let mut cx = HeadlessAppContext::with_asset_source(text, Arc::new(Assets));
        cx.update(|cx| {
            gpui_base::init(cx);
            crate::keys::bind(cx);
            assets::load_fonts(cx);
        });
        let window = cx
            .open_window(size(px(WINDOW.0), px(WINDOW.1)), |window, cx| {
                let saved = (Saved::default(), None);
                let project = std::path::PathBuf::new();
                cx.new(|cx| {
                    Root::new(window, cx, |window, cx| {
                        Shell::new(RunMode::Test, Chosen::None, project, saved, window, cx)
                    })
                })
            })
            .expect("a window opens");
        let shell = cx
            .read_window(&window, |root, cx| root.read(cx).shell().clone())
            .expect("the window has a shell");
        let mut stage = Self {
            shell,
            window: window.into(),
            cx,
        };
        stage.settle();
        stage
    }

    fn act<R>(&mut self, act: impl FnOnce(&Entity<Shell>, &mut Window, &mut App) -> R) -> R {
        let shell = self.shell.clone();
        self.cx
            .update_window(self.window, |_, window, cx| act(&shell, window, cx))
            .expect("the window is open")
    }

    fn frame(
        &mut self,
        act: impl FnOnce(&Entity<Shell>, &mut Window, &mut App),
    ) -> Option<Duration> {
        let mut took = Duration::ZERO;
        let work = work_done_by(|| took = self.timed(act));
        (work.of(Counted::RootRender) > 0).then_some(took)
    }

    fn timed(&mut self, act: impl FnOnce(&Entity<Shell>, &mut Window, &mut App)) -> Duration {
        let started = Instant::now();
        self.act(|shell, window, cx| {
            act(shell, window, cx);
            window.simulate_next_frame(cx);
        });
        let took = started.elapsed();
        motion::advance(FRAME_AT_120.saturating_sub(took));
        self.cx.advance_clock(FRAME_AT_120);
        took
    }

    fn settle(&mut self) -> Vec<Duration> {
        self.cx.run_until_parked();
        let frames = std::iter::from_fn(|| self.frame(|_, _, _| {}));
        frames.take(MOST_SETTLING_FRAMES).collect()
    }

    fn add_chat(&mut self, chat: impl FnOnce(ThreadId) -> crate::threads::Thread) -> ThreadId {
        self.act(|shell, _, cx| {
            shell.update(cx, |shell, _| {
                let id = shell.threads.new_id();
                shell.threads.add_last(chat(id));
                id
            })
        })
    }

    fn go_to(&mut self, place: Place) -> Duration {
        self.frame(|shell, window, cx| {
            shell.update(cx, |shell, cx| shell.navigate_to(place, window, cx));
        })
        .expect("a new screen is drawn")
    }

    fn open_settled(&mut self, id: ThreadId) {
        self.go_to(Place::Thread(id));
        self.settle();
    }

    fn scroll(&mut self) -> Vec<Duration> {
        let wheel = |distance: f32| {
            PlatformInput::ScrollWheel(ScrollWheelEvent {
                position: point(px(800.), px(300.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(distance))),
                ..Default::default()
            })
        };
        (0..SCROLL_FRAMES)
            .filter_map(|number| {
                let distance = if number < SCROLL_FRAMES / 2 {
                    90.
                } else {
                    -90.
                };
                self.frame(|_, window, cx| {
                    window.dispatch_event(wheel(distance), cx);
                })
            })
            .collect()
    }

    fn stream(&mut self, id: ThreadId, frames: usize) -> Vec<Duration> {
        (0..frames)
            .filter_map(|_| {
                self.frame(|shell, _, cx| {
                    shell.update(cx, |shell, cx| {
                        shell.apply_live_events(id, vec![word("streaming", "a few words ")], cx);
                        cx.notify();
                    });
                })
            })
            .collect()
    }
}

fn milliseconds(time: Duration) -> f64 {
    (time.as_secs_f64() * 1_000_000.).round() / 1_000.
}

fn report(scenario: &str, mut frames: Vec<Duration>) {
    frames.sort();
    assert!(!frames.is_empty(), "{scenario} drew nothing");
    let at = |percent: usize| milliseconds(frames[(percent * frames.len()).div_ceil(100) - 1]);
    let over = |budget: Duration| {
        let missed = frames.iter().filter(|frame| **frame > budget).count();
        (missed as f64 * 1_000. / frames.len() as f64).round() / 10.
    };
    say(&json!({
        "scenario": scenario, "frames": frames.len(),
        "p50Ms": at(50), "p95Ms": at(95), "p99Ms": at(99), "maxMs": at(100),
        "over120HzPercent": over(FRAME_AT_120), "over60HzPercent": over(FRAME_AT_60),
    }));
}

fn say(result: &Value) {
    println!("\nperf-result {result}");
}

fn long_chat_scroll() {
    let mut stage = Stage::new();
    let id = stage.add_chat(|id| thread_with(id, LONG_CHAT));
    stage.open_settled(id);
    report("long chat scroll", stage.scroll());
}

fn very_long_turn() {
    let mut stage = Stage::new();
    let id = stage.add_chat(long_turn);
    stage.open_settled(id);
    report("500-block turn scroll", stage.scroll());
    stage.act(|shell, _, cx| {
        shell.update(cx, |shell, _| {
            let thread = shell.thread_mut(id).expect("the chat");
            thread.last_turn().expect("a turn").live.end = None;
            thread.transcript.scroll_to_bottom();
        });
    });
    report("500-block turn streaming", stage.stream(id, STREAM_FRAMES));
}

fn chat_open_and_switch() {
    let mut stage = Stage::new();
    let chats: Vec<ThreadId> = (0..CHATS)
        .map(|_| stage.add_chat(|id| thread_with(id, LONG_CHAT)))
        .collect();
    let mut settling = Vec::new();
    let opened = chats
        .iter()
        .map(|id| {
            let first = stage.go_to(Place::Thread(*id));
            settling.extend(stage.settle());
            first
        })
        .collect();
    report("chat open, first frame", opened);
    report("chat open, frames until it rests", settling);
    let switched = chats
        .iter()
        .cycle()
        .take(CHATS * 3)
        .map(|id| {
            let first = stage.go_to(Place::Thread(*id));
            stage.settle();
            first
        })
        .collect();
    report("chat switch, first frame", switched);
}

fn panel_slide() {
    let mut stage = Stage::new();
    let id = stage.add_chat(|id| thread_with(id, LONG_CHAT));
    stage.open_settled(id);
    let mut frames = Vec::new();
    for _ in 0..PANEL_SLIDES {
        frames.extend(stage.frame(|shell, _, cx| {
            shell.update(cx, |shell, cx| {
                if shell.panes.dock.is_panel_open() {
                    shell.toggle_panel();
                } else {
                    shell.show_tab(PanelTab::Files);
                }
                cx.notify();
            });
        }));
        frames.extend(stage.settle());
    }
    report("panel slide", frames);
}

fn wallpaper_resize() {
    let folder = tempfile::tempdir().expect("a temp folder");
    let path = folder.path().join("synthetic.png");
    image::RgbaImage::from_fn(WALLPAPER.0, WALLPAPER.1, |x, y| {
        image::Rgba([(x / 16) as u8, (y / 9) as u8, (x ^ y) as u8, 255])
    })
    .save(&path)
    .expect("a synthetic picture");
    let mut stage = Stage::new();
    let id = stage.add_chat(|id| thread_with(id, 12));
    stage.open_settled(id);
    let picture = wallpaper::load(&path).expect("the picture loads");
    stage.act(|shell, _, cx| {
        shell.update(cx, |shell, cx| {
            shell.wallpaper.set_image(picture, path);
            shell.wallpaper.settings = WallpaperSettings {
                in_chats: InChats::Shown,
                blur: 8,
                ..WallpaperSettings::default()
            };
            cx.notify();
        });
    });
    stage.settle();
    let mut frames = Vec::new();
    let work = work_done_by(|| {
        for number in 1..=WALLPAPER_RESIZES {
            let smaller = number as f32 * 4.;
            frames.push(stage.timed(|_, window, cx| {
                window.resize(size(px(WINDOW.0 - smaller), px(WINDOW.1 - smaller)));
                window.bounds_changed(cx);
            }));
        }
    });
    work.report("24 window resizes with a wallpaper");
    report("wallpaper resize, blur and dither", frames);
}

fn memory() -> Vec<f64> {
    let id = std::process::id();
    let output = if cfg!(windows) {
        let sizes = "WorkingSet64,PrivateMemorySize64,PeakWorkingSet64,PeakPagedMemorySize64";
        let ask = format!("$p = Get-Process -Id {id}; '{sizes}' -split ',' | % {{ $p.$_ }}");
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &ask])
            .output()
    } else {
        let ask = format!("ps -o rss=,vsz= -p {id} | awk '{{print $1*1024, $2*1024}}'");
        Command::new("sh").args(["-c", &ask]).output()
    };
    let said = String::from_utf8(output.expect("the system tells").stdout).expect("numbers");
    said.split_whitespace()
        .map(|bytes| (bytes.parse::<f64>().expect("a size") / MIB * 10.).round() / 10.)
        .collect()
}

fn memory_soak() {
    let mut stage = Stage::new();
    let before = memory();
    let mut chats = Vec::new();
    for _ in 0..SOAK_ROUNDS {
        let id = stage.add_chat(|id| thread_with(id, SOAK_CHAT));
        chats.push(id);
        stage.open_settled(id);
        stage.act(|shell, _, cx| shell.update(cx, |shell, _| start_turn_in(shell, id)));
        stage.stream(id, SOAK_FRAMES);
    }
    let open = memory();
    stage.go_to(Place::Home);
    stage.settle();
    let left = memory();
    stage.act(|shell, _, cx| {
        shell.update(cx, |shell, cx| {
            for id in chats {
                shell.archive(id, cx);
            }
            cx.notify();
        });
    });
    stage.settle();
    let removed = memory();
    let sizes = |sizes: &[f64]| json!({ "workingSetMb": sizes[0], "privateMb": sizes[1] });
    let peak = removed.get(2..4).map(sizes);
    say(&json!({
        "scenario": "memory soak", "rounds": SOAK_ROUNDS, "entriesPerChat": SOAK_CHAT,
        "before": sizes(&before), "peak": peak, "allChatsStreamed": sizes(&open),
        "backAtHome": sizes(&left), "chatsRemoved": sizes(&removed),
    }));
}

#[test]
#[ignore = "measures time; scripts/measure-mori.ps1 runs it in a release build"]
fn release_timings() {
    memory_soak();
    long_chat_scroll();
    very_long_turn();
    chat_open_and_switch();
    panel_slide();
    wallpaper_resize();
}
