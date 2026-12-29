use std::time::Duration;

use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, FontWeight, IntoElement,
    Render, SharedString, SystemNotification, Task, TextRun, TitlebarOptions, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, point, px,
    size,
};

use super::Shell;
use crate::{
    desktop,
    notifications::{self, Headline, Notice, NoticeSwitch, NoticeSwitches},
    theme,
    threads::{Place, Thread, ThreadId},
};

const IN_KRATOS_FOR: Duration = Duration::from_secs(5);
const ON_DESKTOP_FOR: Duration = Duration::from_secs(8);
const FROM_SCREEN_EDGE: f32 = 18.;
const BETWEEN_PILLS: f32 = 10.;
const WIDEST_ON_DESKTOP: f32 = 460.;

struct Told {
    headline: Headline,
    chats: Vec<ThreadId>,
}

struct Board {
    told: Vec<Told>,
    until: Task<()>,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            told: Vec::new(),
            until: Task::ready(()),
        }
    }
}

impl Board {
    fn tell(&mut self, headline: Headline, chat: ThreadId) {
        let mut chats = self.take(headline);
        chats.retain(|known| *known != chat);
        chats.push(chat);
        self.told.push(Told { headline, chats });
    }

    fn take(&mut self, headline: Headline) -> Vec<ThreadId> {
        let known = self.told.iter().position(|told| told.headline == headline);
        known.map_or_else(Vec::new, |index| self.told.remove(index).chats)
    }

    fn forget(&mut self, chat: ThreadId) {
        for told in &mut self.told {
            told.chats.retain(|known| *known != chat);
        }
    }
}

pub(super) struct Notices {
    kratos: AnyWindowHandle,
    in_kratos: Board,
    on_desktop: Board,
    pills: Vec<WindowHandle<DesktopPill>>,
    opened: usize,
    is_quiet: fn() -> bool,
    play_sound: fn(),
    pub(super) switches: NoticeSwitches,
}

impl Notices {
    pub(super) fn new(kratos: AnyWindowHandle, switches: NoticeSwitches) -> Self {
        Self {
            kratos,
            in_kratos: Board::default(),
            on_desktop: Board::default(),
            pills: Vec::new(),
            opened: 0,
            is_quiet: desktop::is_quiet,
            play_sound: desktop::play_notice_sound,
            switches,
        }
    }

    pub(super) fn forget(&mut self, chat: ThreadId) {
        self.in_kratos.forget(chat);
        self.on_desktop.forget(chat);
    }
}

pub(super) struct Shown {
    pub(super) headline: Headline,
    pub(super) pill: AnyElement,
}

impl Shell {
    pub(super) fn tell_news(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(headline) = self.thread_mut(id).and_then(Thread::take_fresh_news) else {
            return;
        };
        let shell = cx.weak_entity();
        let kratos = self.notices.kratos;
        cx.defer(move |cx| {
            kratos
                .update(cx, |_, window, cx| {
                    shell.update(cx, |shell, cx| shell.tell(id, headline, window, cx))
                })
                .ok();
        });
    }

    fn tell(
        &mut self,
        id: ThreadId,
        headline: Headline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.notices.switches.tells(headline) {
            return;
        }
        if !window.is_window_active() {
            self.tell_outside(id, headline, cx);
        } else if !self.is_in_front_of_you(id, window) {
            let board = &mut self.notices.in_kratos;
            board.tell(headline, id);
            board.until = cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(IN_KRATOS_FOR).await;
                shell
                    .update(cx, |shell, cx| {
                        shell.notices.in_kratos.told.clear();
                        cx.notify();
                    })
                    .ok();
            });
            cx.notify();
        }
    }

    fn notice(&self, told: &Told) -> Option<Notice> {
        let titles: Vec<SharedString> = told
            .chats
            .iter()
            .filter_map(|chat| self.thread(*chat))
            .filter(|thread| thread.news() == Some(told.headline))
            .map(|thread| thread.title.clone())
            .collect();
        Notice::about(told.headline, &titles)
    }

    pub(super) fn notice_in_title_bar(&self, cx: &Context<Self>) -> Option<Shown> {
        let (told, notice) = self
            .notices
            .in_kratos
            .told
            .iter()
            .rev()
            .find_map(|told| Some((told, self.notice(told)?)))?;
        let chat = *told.chats.last()?;
        let open = Self::action(cx, move |shell, window, cx| {
            shell.open_from_notice(chat, window, cx);
        });
        Some(Shown {
            headline: told.headline,
            pill: notifications::in_title_bar(&notice, move |window, cx| open(window, cx)),
        })
    }

    fn open_from_notice(&mut self, chat: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.notices.forget(chat);
        if self.thread(chat).is_some() {
            self.navigate_to(Place::Thread(chat), window, cx);
            self.show_newest();
        }
        cx.notify();
    }

    fn tell_outside(&mut self, id: ThreadId, headline: Headline, cx: &mut Context<Self>) {
        let is_quiet = self.notices.is_quiet;
        cx.spawn(async move |shell, cx| {
            if cx.background_spawn(async move { is_quiet() }).await {
                return;
            }
            shell
                .update(cx, |shell, cx| {
                    if shell.notices.switches.is_on(NoticeSwitch::Sound) {
                        (shell.notices.play_sound)();
                    }
                    shell.notices.on_desktop.tell(headline, id);
                    if cfg!(windows) {
                        shell.show_pills(cx);
                    } else {
                        shell.ask_the_system_to_tell(headline, cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    fn ask_the_system_to_tell(&self, headline: Headline, cx: &App) {
        let board = &self.notices.on_desktop;
        let told = board.told.iter().find(|told| told.headline == headline);
        let Some((notice, chat)) =
            told.and_then(|told| Some((self.notice(told)?, *told.chats.last()?)))
        else {
            return;
        };
        cx.show_system_notification(SystemNotification {
            tag: chat.to_string().into(),
            title: notice.who,
            body: notice.what,
            actions: Vec::new(),
        });
    }

    fn show_pills(&mut self, cx: &mut Context<Self>) {
        self.close_pills(cx);
        let pills: Vec<(Notice, ThreadId)> = self
            .notices
            .on_desktop
            .told
            .iter()
            .rev()
            .filter_map(|told| {
                let notice = self.notice(told)?.outside_kratos();
                Some((notice, *told.chats.last()?))
            })
            .collect();
        for (nth, (notice, chat)) in pills.into_iter().enumerate() {
            self.notices.opened += 1;
            let name = format!(
                "Kratos {} notice {}",
                std::process::id(),
                self.notices.opened
            );
            let pill = DesktopPill {
                notice,
                chat,
                shell: cx.weak_entity(),
                kratos: self.notices.kratos,
            };
            self.notices.pills.extend(pill.open(nth, name, cx));
        }
        self.notices.on_desktop.until = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(ON_DESKTOP_FOR).await;
            shell.update(cx, Self::clear_desktop).ok();
        });
    }

    fn close_pills(&mut self, cx: &mut App) {
        for pill in self.notices.pills.drain(..) {
            pill.update(cx, |_, window, _| window.remove_window()).ok();
        }
    }

    pub(super) fn clear_desktop(&mut self, cx: &mut Context<Self>) {
        self.notices.on_desktop.told.clear();
        let shell = cx.weak_entity();
        cx.defer(move |cx| {
            shell.update(cx, |shell, cx| shell.close_pills(cx)).ok();
        });
    }

    pub(super) fn listen_to_system_notices(cx: &Context<Self>) {
        let shell = cx.weak_entity();
        cx.on_system_notification_response(move |response, cx| {
            if let Ok(chat) = response.tag.parse() {
                open_in_kratos(&shell, chat, cx);
            }
        });
    }
}

fn open_in_kratos(shell: &WeakEntity<Shell>, chat: ThreadId, cx: &mut App) {
    let Ok(kratos) = shell.read_with(cx, |shell, _| shell.notices.kratos) else {
        return;
    };
    kratos
        .update(cx, |_, window, cx| {
            window.activate_window();
            shell.update(cx, |shell, cx| {
                shell.clear_desktop(cx);
                shell.open_from_notice(chat, window, cx);
            })
        })
        .ok();
}

struct DesktopPill {
    notice: Notice,
    chat: ThreadId,
    shell: WeakEntity<Shell>,
    kratos: AnyWindowHandle,
}

impl DesktopPill {
    fn open(self, nth: usize, name: String, cx: &mut App) -> Option<WindowHandle<Self>> {
        let screen = cx.primary_display()?.visible_bounds();
        let width = self.width(cx)?;
        let from_bottom =
            FROM_SCREEN_EDGE + (notifications::ON_DESKTOP_HEIGHT + BETWEEN_PILLS) * nth as f32;
        let corner = screen.bottom_right();
        let bounds = Bounds::new(
            point(
                corner.x - px(width + FROM_SCREEN_EDGE),
                corner.y - px(from_bottom + notifications::ON_DESKTOP_HEIGHT),
            ),
            size(px(width), px(notifications::ON_DESKTOP_HEIGHT)),
        );
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(name.clone().into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let pill = cx.open_window(options, |_, cx| cx.new(|_| self)).ok()?;
        let scale = pill.update(cx, |_, window, _| window.scale_factor()).ok()?;
        cx.spawn(async move |_| desktop::show_without_focus(&name, bounds, scale))
            .detach();
        Some(pill)
    }

    fn width(&self, cx: &mut App) -> Option<f32> {
        let words = [
            (self.notice.who.clone(), FontWeight::MEDIUM),
            (self.notice.what.clone(), FontWeight::NORMAL),
        ];
        let text: f32 = self
            .kratos
            .update(cx, |_, window, _| {
                words
                    .into_iter()
                    .map(|(text, weight)| {
                        let run = TextRun {
                            len: text.len(),
                            font: gpui::Font {
                                weight,
                                ..gpui::font(theme::UI_FONT)
                            },
                            color: gpui::black(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let size = px(notifications::ON_DESKTOP_TEXT);
                        let line = window.text_system().shape_line(text, size, &[run], None);
                        f32::from(line.width)
                    })
                    .sum()
            })
            .ok()?;
        Some(notifications::desktop_width(text).min(WIDEST_ON_DESKTOP))
    }
}

impl Render for DesktopPill {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let shell = self.shell.clone();
        let chat = self.chat;
        notifications::on_desktop(&self.notice, move |_, cx| {
            let shell = shell.clone();
            cx.defer(move |cx| open_in_kratos(&shell, chat, cx));
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use kratos_protocol::{ThreadEventBody, TurnChanges, TurnId, TurnOutcome};

    use super::*;
    use crate::{
        agent::Turn, live::sample_event, settings_page::Change, shell::long_thread::open_threads,
        threads::Entry,
    };

    fn finish(shell: &Entity<Shell>, id: ThreadId, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let thread = shell.thread_mut(id).expect("the chat");
            thread.entries.push(Entry::Agent(Turn::live()));
            let ended = ThreadEventBody::TurnCompleted {
                turn_id: TurnId::new("turn".into()),
                outcome: TurnOutcome::Completed,
                changes: TurnChanges::default(),
                context: None,
                thought_ms: 0,
            };
            shell.apply_live_events(id, vec![sample_event(ended)], cx);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn open_chats(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let (shell, cx) = open_threads(cx, [2, 2, 2]);
        shell.update(cx, |shell, _| shell.notices.is_quiet = || false);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (shell, cx)
    }

    fn is_noticed(cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds("notice").is_some()
    }

    fn pills(cx: &mut VisualTestContext) -> usize {
        cx.windows().len() - 1
    }

    fn wait(time: Duration, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_chat_that_finishes_elsewhere_is_told_for_a_few_seconds(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        finish(&shell, 1, cx);
        assert!(is_noticed(cx));
        wait(IN_KRATOS_FOR, cx);
        assert!(!is_noticed(cx));
        assert_eq!(pills(cx), 0, "you are in Kratos");
    }

    #[gpui::test]
    fn the_chat_in_front_of_you_is_never_told(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        finish(&shell, 0, cx);
        assert!(!is_noticed(cx));
        assert_eq!(pills(cx), 0);
    }

    #[gpui::test]
    fn pressing_a_notice_opens_its_chat(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        finish(&shell, 1, cx);
        let notice = cx.debug_bounds("notice").expect("the notice");
        cx.simulate_click(notice.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(!is_noticed(cx));
        shell.read_with(cx, |shell, _| assert_eq!(shell.place(), Place::Thread(1)));
    }

    #[gpui::test]
    fn in_another_app_chats_that_finish_share_one_pill(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        cx.deactivate_window();
        finish(&shell, 0, cx);
        finish(&shell, 1, cx);
        assert_eq!(pills(cx), usize::from(cfg!(windows)));
        shell.read_with(cx, |shell, cx| {
            let notice = if cfg!(windows) {
                shell.notices.pills[0]
                    .read(cx)
                    .expect("the pill")
                    .notice
                    .clone()
            } else {
                assert_eq!(shell.notices.on_desktop.told.len(), 1);
                shell
                    .notice(&shell.notices.on_desktop.told[0])
                    .expect("the notice")
                    .outside_kratos()
            };
            assert_eq!(notice.who, "2 chats");
            assert_eq!(notice.what, "finished in Kratos");
        });
        if cfg!(windows) {
            wait(ON_DESKTOP_FOR, cx);
            assert_eq!(pills(cx), 0);
        }
    }

    #[gpui::test]
    fn pressing_the_pill_in_another_app_opens_its_chat(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        cx.deactivate_window();
        finish(&shell, 1, cx);
        let weak = shell.downgrade();
        cx.update(|_, cx| cx.defer(move |cx| open_in_kratos(&weak, 1, cx)));
        cx.run_until_parked();
        assert_eq!(pills(cx), 0);
        shell.read_with(cx, |shell, _| assert_eq!(shell.place(), Place::Thread(1)));
    }

    #[gpui::test]
    fn do_not_disturb_keeps_the_desktop_quiet(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        shell.update(cx, |shell, _| shell.notices.is_quiet = || true);
        cx.deactivate_window();
        finish(&shell, 1, cx);
        assert_eq!(pills(cx), 0);
    }

    #[gpui::test]
    fn a_notice_switched_off_in_settings_is_not_told_anywhere(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.handle_settings_change(Change::Notice(NoticeSwitch::Finished), window, cx);
        });
        finish(&shell, 1, cx);
        assert!(!is_noticed(cx));
        cx.deactivate_window();
        finish(&shell, 2, cx);
        assert_eq!(pills(cx), 0);
        shell.read_with(cx, |shell, _| {
            assert!(shell.notices.switches.tells(Headline::NeedsApproval));
        });
    }

    #[gpui::test]
    fn the_sound_plays_only_once_it_is_switched_on(cx: &mut TestAppContext) {
        static PLAYED: AtomicUsize = AtomicUsize::new(0);
        let (shell, cx) = open_chats(cx);
        shell.update(cx, |shell, _| {
            shell.notices.play_sound = || {
                PLAYED.fetch_add(1, Ordering::Relaxed);
            };
        });
        cx.deactivate_window();
        finish(&shell, 1, cx);
        assert_eq!(PLAYED.load(Ordering::Relaxed), 0);
        shell.update(cx, |shell, _| {
            shell.notices.switches.toggle(NoticeSwitch::Sound)
        });
        finish(&shell, 2, cx);
        assert_eq!(PLAYED.load(Ordering::Relaxed), 1);
    }

    #[gpui::test]
    fn closing_kratos_leaves_no_pill_behind(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        cx.deactivate_window();
        finish(&shell, 1, cx);
        assert_eq!(pills(cx), usize::from(cfg!(windows)));
        assert!(cx.simulate_close());
        cx.run_until_parked();
        assert!(cx.windows().len() <= 1, "only the closing window is left");
    }

    #[gpui::test]
    fn coming_back_to_kratos_clears_the_desktop(cx: &mut TestAppContext) {
        let (shell, cx) = open_chats(cx);
        cx.deactivate_window();
        finish(&shell, 1, cx);
        assert_eq!(pills(cx), usize::from(cfg!(windows)));
        shell.read_with(cx, |shell, _| {
            assert!(!shell.notices.on_desktop.told.is_empty());
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert_eq!(pills(cx), 0);
        shell.read_with(cx, |shell, _| {
            assert!(shell.notices.on_desktop.told.is_empty());
        });
    }
}
