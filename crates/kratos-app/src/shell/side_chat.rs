use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, Focusable as _, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
use gpui_base::input::{InputEvent, TextareaState};

use super::{
    Shell,
    conversation::{append_message, send_button},
};
use crate::{
    composer::{AboveReply, Attaching, ComposerControls, ReviewSlot, side_reply_composer},
    live::{Part, Trouble},
    side_panel::PanelTab,
    theme,
    thread_view::{self, title_from},
    threads::{BringBack, Place, QueuedMessage, Thread, ThreadId, ThreadKind},
    ui,
};

pub(super) const HINT: &str = "Ask about this chat";
const COMMAND: &str = "/btw";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SideBox {
    #[default]
    SideChat,
    Helper(ThreadId),
}

pub(super) fn composer_input(
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> Entity<TextareaState> {
    let input = cx.new(|cx| ui::textarea((1, 6), HINT, window, cx).submit_on_enter(true));
    cx.subscribe_in(
        &input,
        window,
        |shell, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => shell.send_side_chat(window, cx),
            InputEvent::Change => {
                shell.dictation.edited(input);
                shell.look_for_mention(input, cx);
                shell.keep_side_chat_draft(cx);
                if let Some(id) = shell.chat_in_panel().map(|chat| chat.id) {
                    shell.write_own_answer(id, cx);
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
            InputEvent::PressEnter { .. } => {}
        },
    )
    .detach();
    input
}

fn question_after_command(text: &str) -> Option<&str> {
    let rest = text.trim().strip_prefix(COMMAND)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

impl Shell {
    pub(super) fn side_chat(&self) -> Option<&Thread> {
        self.threads.side_chat_about(self.current()?.id)
    }

    fn side_chat_on_screen(&self) -> Option<&Thread> {
        self.side_chat().filter(|_| self.shows_side_chat())
    }

    pub(super) fn shows_side_chat(&self) -> bool {
        self.panes.dock.is_panel_open()
            && self.panes.panel.shows_its_tabs()
            && self.panes.panel.shows(PanelTab::SideChat)
    }

    pub(super) fn chat_in_panel(&self) -> Option<&Thread> {
        self.helper_chat_on_screen().or_else(|| self.side_chat())
    }

    pub(super) fn chat_on_panel_screen(&self) -> Option<&Thread> {
        self.helper_chat_on_screen()
            .or_else(|| self.side_chat_on_screen())
    }

    pub(super) fn can_ask_aside(&self) -> bool {
        self.current()
            .is_some_and(|thread| thread.remote().is_some() && thread.kind == ThreadKind::OnItsOwn)
    }

    pub(super) fn input_of(&self, id: ThreadId) -> &Entity<TextareaState> {
        if self.place() == Place::Thread(id) {
            &self.reply
        } else {
            &self.side_reply
        }
    }

    pub(super) fn settle_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side_chat().is_none() {
            self.panes.panel.close(&PanelTab::SideChat);
        }
        self.panes.side_box = SideBox::SideChat;
        self.fill_side_box(window, cx);
    }

    pub(super) fn settle_side_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self
            .helper_chat_on_screen()
            .map_or(SideBox::SideChat, |helper| SideBox::Helper(helper.id));
        self.select_side_box(wanted, window, cx);
    }

    pub(super) fn select_side_box(
        &mut self,
        wanted: SideBox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if wanted != self.panes.side_box {
            self.panes.side_box = wanted;
            self.fill_side_box(window, cx);
            self.refresh_side_skills(cx);
        }
    }

    fn fill_side_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dictation.input() == Some(&self.side_reply) {
            self.dictation = super::Dictation::Idle;
        }
        let draft = self.side_box_draft().cloned().unwrap_or_default();
        self.side_reply
            .update(cx, |reply, cx| reply.set_value(draft, window, cx));
    }

    fn side_box_draft(&mut self) -> Option<&mut SharedString> {
        let chat = match self.panes.side_box {
            SideBox::SideChat => self.side_chat().map(|side_chat| side_chat.id),
            SideBox::Helper(id) => Some(id),
        };
        match chat {
            Some(id) => self.thread_mut(id).map(|chat| &mut chat.draft.text),
            None => self
                .current_mut()
                .map(|parent| &mut parent.unsent_side_chat),
        }
    }

    pub(super) fn keep_draft_of(&mut self, id: ThreadId, cx: &Context<Self>) {
        if self.place() == Place::Thread(id) {
            self.keep_draft(cx);
        } else {
            self.keep_side_chat_draft(cx);
        }
    }

    pub(super) fn keep_side_chat_draft(&mut self, cx: &Context<Self>) {
        let text = self.side_reply.read(cx).value();
        if let Some(draft) = self.side_box_draft() {
            *draft = text;
        }
    }

    pub(super) fn asked_aside(&self, cx: &Context<Self>) -> Option<SharedString> {
        let text = self.reply.read(cx).value();
        question_after_command(&text)
            .filter(|_| self.can_ask_aside())
            .map(|question| question.to_owned().into())
    }

    pub(super) fn ask_from_composer(
        &mut self,
        question: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reply.update(cx, |reply, cx| reply.clean(window, cx));
        self.keep_draft(cx);
        self.open_side_chat(window, cx);
        if !question.is_empty() {
            let message = self.point_at_mentions(&self.side_reply, &question);
            self.send_aside(message, cx);
        }
    }

    pub(super) fn open_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(PanelTab::SideChat);
        self.type_aside(window, cx);
    }

    pub(super) fn type_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_side_box(SideBox::SideChat, window, cx);
        self.show_newest_aside();
        self.side_reply
            .update(cx, |reply, cx| crate::text_box::type_in(reply, window, cx));
        cx.notify();
    }

    fn show_newest_aside(&self) {
        if let Some(chat) = self.chat_in_panel() {
            chat.transcript.scroll_to_bottom();
        }
    }

    pub(super) fn take_side_chat_text(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<QueuedMessage> {
        let text: SharedString = self.side_reply.read(cx).value().trim().to_owned().into();
        if text.is_empty() {
            return None;
        }
        self.side_reply
            .update(cx, |reply, cx| reply.clean(window, cx));
        self.keep_side_chat_draft(cx);
        Some(self.point_at_mentions(&self.side_reply, &text))
    }

    fn send_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dictation = super::Dictation::Idle;
        let chat = self.chat_in_panel().map(|chat| chat.id);
        let denied = chat.is_some_and(|id| self.deny_with_message(id, window, cx));
        if !denied && let Some(message) = self.take_side_chat_text(window, cx) {
            self.send_aside(message, cx);
            if let Some(id) = chat {
                self.end_edit(id, window, cx);
            }
        }
        cx.notify();
    }

    fn send_aside(&mut self, (text, skills): QueuedMessage, cx: &mut Context<Self>) {
        match self.chat_in_panel().map(|chat| chat.id) {
            Some(id) => {
                if !self.answer_with_message(id, &text, &skills, cx) {
                    self.send_to_thread(id, text, skills, cx);
                }
            }
            None => self.start_side_chat((text, skills), cx),
        }
        self.show_newest_aside();
    }

    fn start_side_chat(&mut self, (text, skills): QueuedMessage, cx: &mut Context<Self>) {
        let id = self.threads.new_id();
        let Some(mut side_chat) = self.current().and_then(|parent| {
            let agent = parent.in_charge();
            let mut side_chat = Thread::new(id, title_from(&text), agent.model);
            side_chat.defaults = parent.defaults;
            side_chat.defaults.set_model(agent.model);
            side_chat.defaults.set_effort(agent.effort());
            side_chat.defaults.plan = true;
            side_chat.workspace = parent.workspace.clone();
            side_chat.kind = ThreadKind::SideChatOf(parent.remote()?.clone());
            Some(side_chat)
        }) else {
            return;
        };
        if let Some(parent) = self.current_mut() {
            side_chat.draft.text = std::mem::take(&mut parent.unsent_side_chat);
        }
        let runner = self.runner(&side_chat);
        let should_send = append_message(&mut side_chat, text, skills, runner);
        self.threads.add_last(side_chat);
        if should_send {
            self.send_live(id, cx);
        }
    }

    fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dictation = super::Dictation::Idle;
        if let Some(id) = self.side_chat().map(|side_chat| side_chat.id) {
            self.archive(id, cx);
            self.keep_side_chat_draft(cx);
        }
        self.open_side_chat(window, cx);
    }

    fn promote_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(side_chat) = self.side_chat() else {
            return;
        };
        let id = side_chat.id;
        let Some(remote) = side_chat.remote().cloned() else {
            return;
        };
        self.spawn_engine_in(
            window,
            cx,
            move |engine| engine.promote(&remote),
            move |shell, promoted, window, cx| match promoted {
                Ok(()) => shell.show_promoted(id, window, cx),
                Err(error) => shell.say_it_stayed(id, "This is still a side chat", &error, cx),
            },
        );
    }

    fn show_promoted(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        thread.kind = ThreadKind::OnItsOwn;
        thread.defaults.plan = false;
        let left = self.place();
        self.tabs.add_in_front(Place::Thread(id));
        self.finish_navigation(left, window, cx);
    }

    fn bring_into_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(side_chat) = self.side_chat() else {
            return;
        };
        if side_chat.backend.bring_back == BringBack::OnItsWay {
            return;
        }
        let id = side_chat.id;
        let Some(remote) = side_chat.remote().cloned() else {
            return;
        };
        let is_asked = self.spawn_engine_in(
            window,
            cx,
            move |engine| engine.bring_side_chat_into_main(&remote),
            move |shell, brought, window, cx| match brought {
                Ok(_) => shell.close_brought_back(id, window, cx),
                Err(error) => {
                    shell.set_bring_back(id, BringBack::NotAsked);
                    shell.say_it_stayed(id, "This is not in the main chat yet", &error, cx);
                }
            },
        );
        if is_asked {
            self.set_bring_back(id, BringBack::OnItsWay);
            cx.notify();
        }
    }

    fn set_bring_back(&mut self, id: ThreadId, bring_back: BringBack) {
        if let Some(side_chat) = self.thread_mut(id) {
            side_chat.backend.bring_back = bring_back;
        }
    }

    fn close_brought_back(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.threads.parent_of(id).map(|parent| parent.id) else {
            return;
        };
        let draft = self
            .thread_mut(id)
            .map(|side_chat| std::mem::take(&mut side_chat.draft.text));
        self.drop_thread(id);
        if let (Some(parent), Some(draft)) = (self.thread_mut(parent), draft) {
            parent.unsent_side_chat = draft;
        }
        if self.place() == Place::Thread(parent) {
            self.close_panel_tab(&PanelTab::SideChat, window, cx);
        }
    }

    fn say_it_stayed(
        &mut self,
        id: ThreadId,
        title: &'static str,
        error: &kratos_api_client::ClientError,
        cx: &mut Context<Self>,
    ) {
        if let Some(turn) = self.thread_mut(id).and_then(Thread::last_turn) {
            let trouble = Trouble::new(title, "Try again.").because(error.to_string());
            turn.live.parts.push(Part::Trouble(trouble));
        }
        cx.notify();
    }

    fn side_chat_controls(&self, window: &Window, cx: &Context<Self>) -> ComposerControls {
        let has_text = !self.side_reply.read(cx).value().trim().is_empty();
        let chat = self.chat_in_panel();
        let id = chat.map(|chat| chat.id);
        ComposerControls {
            focused: self.side_reply.focus_handle(cx).is_focused(window),
            microphone: self.microphone(&self.side_reply, cx),
            button: send_button(has_text, chat),
            send: Self::action(cx, Self::send_side_chat),
            stop: Self::action(cx, move |shell, _, cx| {
                if let Some(id) = id {
                    shell.stop_turn(id, cx);
                }
            }),
            attaching: Attaching::Nothing,
            picker: self.picker.clone(),
            access: self.access_picker.clone(),
            context: self.context_meter.clone(),
            review: ReviewSlot::Hidden,
            attachments: Vec::new(),
            mentions: self.shown_mentions(&self.side_reply, window, cx),
            drop: Rc::new(|_, _, _| {}),
            paste: Rc::new(|_, _| false),
            quota: crate::composer::QuotaStrip::Hidden,
        }
    }

    pub(super) fn side_chat_view(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        self.current()?;
        let side_chat = self.side_chat();
        let composer = self.side_composer(side_chat, window, cx);
        let conversation = match side_chat {
            Some(side_chat) => self.side_conversation(side_chat, composer, cx),
            None => blank(composer),
        };
        Some(
            div()
                .id("side-chat")
                .debug_selector(|| "side-chat".to_owned())
                .size_full()
                .flex()
                .flex_col()
                .children(side_chat.map(|side_chat| Self::side_chat_header(side_chat, cx)))
                .child(div().flex_1().min_h_0().child(conversation))
                .into_any_element(),
        )
    }

    pub(super) fn side_composer(
        &self,
        chat: Option<&Thread>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        if self.chat_in_panel().map(|thread| thread.id) != chat.map(|thread| thread.id) {
            let target = chat
                .filter(|thread| thread.kind.is_helper())
                .map_or(SideBox::SideChat, |thread| SideBox::Helper(thread.id));
            return ui::text_button("reply-here", "Reply here")
                .debug_selector(|| "reply-here".to_owned())
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.select_side_box(target, window, cx);
                    shell.side_reply.focus_handle(cx).focus(window, cx);
                    cx.notify();
                }))
                .into_any_element();
        }
        let above = chat.map_or_else(AboveReply::default, |chat| {
            self.above_reply(chat, window, cx)
        });
        side_reply_composer(&self.side_reply, self.side_chat_controls(window, cx), above)
            .into_any_element()
    }

    pub(super) fn side_conversation(
        &self,
        side_chat: &Thread,
        composer: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = side_chat.id;
        let on_action = Self::callback2(cx, move |shell, entry, act, window, cx| {
            shell.act_in_thread(id, (entry, act), window, cx);
        });
        let scope = self.scope_of(side_chat, &on_action);
        let status = self.status_in_chat(side_chat, &self.side_advisor, cx);
        thread_view::thread(
            side_chat,
            &scope,
            &Self::jumps_in(id, cx),
            (0., 0.),
            status,
            (None, Some(composer)),
        )
        .into_any_element()
    }

    fn side_chat_header(side_chat: &Thread, cx: &Context<Self>) -> AnyElement {
        let start_over = Self::action(cx, Self::start_over);
        let promote = Self::action(cx, Self::promote_side_chat);
        div()
            .flex_none()
            .min_h(px(36.))
            .py(px(4.))
            .pl(px(16.))
            .pr(px(6.))
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .text_size(px(12.5))
            .text_color(theme::text_muted())
            .child(div().flex_1().child("Reads only"))
            .when(side_chat.remote().is_some(), |header| {
                header
                    .when(!side_chat.entries.is_empty(), |header| {
                        header.child(bring_button(side_chat.backend.bring_back, cx))
                    })
                    .child(
                        ui::text_button("side-chat-promote", "Open as its own thread")
                            .debug_selector(|| "side-chat-promote".to_owned())
                            .tooltip(ui::hint(
                                "Turn this into its own thread that can change files",
                            ))
                            .on_click(move |_, window, cx| promote(window, cx)),
                    )
            })
            .child(
                ui::text_button("side-chat-start-over", "Start over")
                    .debug_selector(|| "side-chat-start-over".to_owned())
                    .tooltip(ui::hint("Close this side chat and ask something new"))
                    .on_click(move |_, window, cx| start_over(window, cx)),
            )
            .into_any_element()
    }
}

fn bring_button(bring_back: BringBack, cx: &Context<Shell>) -> Stateful<Div> {
    let name = "side-chat-bring-into-main";
    match bring_back {
        BringBack::NotAsked => ui::text_button(name, "Bring into main chat")
            .debug_selector(move || name.to_owned())
            .tooltip(ui::hint(
                "Post a summary into the main chat and close this side chat",
            ))
            .on_click(cx.listener(|shell, _, window, cx| shell.bring_into_main(window, cx))),
        BringBack::OnItsWay => ui::text_button(name, "Bringing into main chat…")
            .debug_selector(|| "side-chat-bringing".to_owned())
            .cursor_default()
            .opacity(0.5),
    }
}

fn blank(composer: AnyElement) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_1()
                .min_h_0()
                .px(px(24.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .text_center()
                .text_size(px(13.))
                .text_color(theme::text_muted())
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(theme::text())
                        .child("Ask a question on the side"),
                )
                .child(div().max_w(px(300.)).child(
                    "It knows what this chat has done so far. It only reads, and the chat keeps \
                     working.",
                )),
        )
        .child(thread_view::composer_place(composer))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{
        Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, TestAppContext,
        VisualTestContext,
    };
    use kratos_api_client::Followed;
    use kratos_protocol::{
        AgentItem, LiveUpdate, MessageInput, MessageOrigin, Question, QuestionId, RequiredText,
        ThreadEventBody, Todo, TodoStatus, TurnId,
    };

    use super::*;
    use crate::{
        agent::Turn,
        answers::sample_item,
        engine::fake::FakeEngine,
        live::Part,
        plan::{PlanStage, Proposal},
        shell::{
            engine_connection::EngineConnection,
            long_thread::{open_threads, settle},
        },
        side_panel::{self, TabSlot},
        threads::Entry,
        title_bar::Waiting,
    };

    const PARENT: ThreadId = 0;
    const QUESTION: &str = "Why keep the old API?";

    fn remote(id: &str) -> kratos_protocol::ThreadId {
        kratos_protocol::ThreadId::new(id.into())
    }

    fn with_engine(cx: &mut TestAppContext) -> (Entity<Shell>, FakeEngine, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let engine = FakeEngine::start();
        let (shell, cx) = open_threads(cx, [4, 2]);
        shell.update(cx, |shell, cx| {
            shell.engine.connect(engine.engine());
            shell
                .thread_mut(PARENT)
                .expect("the parent")
                .set_remote(remote("t"));
            cx.notify();
        });
        settle(cx);
        (shell, engine, cx)
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let place = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"));
        cx.simulate_click(place.center(), Modifiers::none());
        settle(cx);
    }

    fn type_and_send(input: &Entity<TextareaState>, text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.set_value(text.to_owned(), window, cx);
                crate::text_box::type_in(input, window, cx);
            });
        });
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
    }

    fn ask_aside(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> ThreadId {
        let reply = shell.read_with(cx, |shell, _| shell.reply.clone());
        type_and_send(&reply, "/btw ", cx);
        let input = shell.read_with(cx, |shell, _| shell.side_reply.clone());
        type_and_send(&input, QUESTION, cx);
        wait_until(shell, cx, |shell| {
            shell
                .side_chat()
                .is_some_and(|side_chat| side_chat.remote().is_some())
        });
        shell.read_with(cx, |shell, _| {
            shell.side_chat().expect("the side chat started").id
        })
    }

    fn wait_until(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        is_done: impl Fn(&Shell) -> bool,
    ) {
        for _ in 0..200 {
            cx.run_until_parked();
            if shell.read_with(cx, |shell, _| is_done(shell)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the shell never got there");
    }

    fn deliver(
        shell: &Entity<Shell>,
        id: ThreadId,
        event: ThreadEventBody,
        cx: &mut VisualTestContext,
    ) {
        let followed: Followed = crate::live::sample_event(event);
        shell.update(cx, |shell, cx| {
            shell.apply_live_events(id, vec![followed], cx);
            cx.notify();
        });
        settle(cx);
    }

    #[gpui::test]
    fn a_narrow_panel_keeps_its_buttons_with_every_tab_there(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(1000.)));
        ask_aside(&shell, cx);
        shell.update(cx, |shell, cx| {
            let turn = shell.thread_mut(PARENT).and_then(Thread::last_turn);
            turn.expect("a turn").live.parts.push(Part::Plan {
                id: "plan".into(),
                plan: Box::new(Proposal::read("# Keep widths\n\n1. Do it".into())),
                stage: PlanStage::Proposed,
            });
            for tab in [
                PanelTab::Plan,
                PanelTab::Changes,
                PanelTab::Files,
                PanelTab::SideChat,
            ] {
                shell.show_tab(tab);
            }
            shell.panes.column_width = side_panel::NARROWEST;
            cx.notify();
        });
        settle(cx);
        let tabs = [
            "panel-plan",
            "panel-changes",
            "panel-files",
            "panel-side-chat",
        ];
        for tab in tabs {
            click(tab, cx);
            let panel = cx.debug_bounds("side-panel").expect("the panel is open");
            assert!(panel.size.width <= gpui::px(side_panel::NARROWEST));
            assert!(cx.debug_bounds("close-panel").is_none());
            let [plus, resize] =
                ["panel-launcher", "resize-panel"].map(|name| cx.debug_bounds(name).expect(name));
            assert!(plus.right() <= resize.left());
            assert!(
                resize.right() <= panel.right(),
                "{resize:?} leaves {panel:?}"
            );
            for name in tabs {
                let tab = cx.debug_bounds(name).expect(name);
                assert!(tab.left() >= panel.left() && tab.right() <= plus.left());
            }
        }
        assert!(
            cx.debug_bounds("split-panel").is_none(),
            "there is no room for two"
        );
        click("panel-launcher", cx);
        click("beside-panel-files", cx);
        shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.panes.panel.current(),
                Some(&TabSlot::Pair(PanelTab::SideChat, PanelTab::Files))
            );
            assert_eq!(shell.panes.panel.launcher, side_panel::Launcher::Closed);
        });
    }

    #[test]
    fn only_the_whole_command_opens_a_side_chat() {
        assert_eq!(question_after_command("/btw why?"), Some("why?"));
        assert_eq!(question_after_command(" /btw "), Some(""));
        assert_eq!(question_after_command("/btween us"), None);
        assert_eq!(question_after_command("say /btw"), None);
    }

    #[gpui::test]
    fn a_question_on_the_side_leaves_the_chat_alone(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        assert!(cx.debug_bounds("panel-side-chat").is_none());
        let entries = shell.read_with(cx, |shell, _| shell.threads[0].entries.len());

        let id = ask_aside(&shell, cx);

        assert!(cx.debug_bounds("panel-side-chat").is_some());
        assert!(cx.debug_bounds("side-chat").is_some());
        let started = engine.sent_to("/api/threads/t/side-chats");
        assert_eq!(started.len(), 1);
        assert!(started[0].contains(QUESTION), "{}", started[0]);
        assert!(engine.sent_to("/api/threads/t/messages").is_empty());
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.threads[0].entries.len(), entries);
            assert!(shell.place() == Place::Thread(PARENT));
            assert!(
                shell
                    .thread(id)
                    .is_some_and(|side_chat| side_chat.defaults.plan)
            );
        });
    }

    #[gpui::test]
    fn its_plan_opens_inside_the_side_chat_and_stays_there(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        let todos = LiveUpdate::Todos {
            turn_id: TurnId::new("turn".into()),
            todos: vec![Todo {
                text: "Read the old API".into(),
                status: TodoStatus::InProgress,
            }],
        };
        shell.update(cx, |shell, cx| {
            let side_chat = shell.thread_mut(id).expect("the side chat");
            side_chat.entries.push(Entry::Agent(Turn::live()));
            let turn = side_chat.last_turn().expect("the agent works");
            turn.live.apply(Followed::Live(todos));
            cx.notify();
        });
        settle(cx);
        let leave: [fn(&mut Shell); 2] = [
            |shell| shell.panes.dock.close_panel(),
            |shell| shell.show_tab(PanelTab::Changes),
        ];
        assert!(cx.debug_bounds("live-count").is_some());
        assert!(cx.debug_bounds("plan-current").is_none(), "one line");
        click("live-line", cx);
        let step = cx.debug_bounds("plan-current").expect("the step");
        let line = cx.debug_bounds("live-line").expect("the line");
        assert!(line.bottom() <= step.top(), "{line:?} {step:?}");
        for leave in leave {
            shell.update(cx, |shell, cx| {
                leave(shell);
                cx.notify();
            });
            settle(cx);
            assert!(cx.debug_bounds("plan-current").is_none());
            assert!(cx.debug_bounds("live-line").is_none());
            shell.update(cx, |shell, cx| {
                shell.show_tab(PanelTab::SideChat);
                cx.notify();
            });
            settle(cx);
            assert!(cx.debug_bounds("plan-current").is_some(), "it stays open");
        }
        click("live-line", cx);
        assert!(cx.debug_bounds("plan-current").is_none());
    }

    #[gpui::test]
    fn the_command_asks_on_the_side(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let reply = shell.read_with(cx, |shell, _| shell.reply.clone());
        type_and_send(&reply, "/btw Why keep the old API?", cx);
        wait_until(&shell, cx, |shell| shell.side_chat().is_some());
        wait_until(&shell, cx, |_| {
            !engine.sent_to("/api/threads/t/side-chats").is_empty()
        });
        assert!(engine.sent_to("/api/threads/t/messages").is_empty());
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.reply.read(cx).value(), "");
        });
    }

    #[gpui::test]
    fn a_side_chat_is_not_listed_beside_its_chat(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        shell.read_with(cx, |shell, _| {
            assert!(shell.threads.listed().all(|thread| thread.id != id));
            assert_eq!(shell.threads.listed().count(), 2);
        });
    }

    #[gpui::test]
    fn another_chat_has_its_own_side_chat_and_draft(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        ask_aside(&shell, cx);
        let input = shell.read_with(cx, |shell, _| shell.side_reply.clone());
        cx.simulate_input("half a");
        settle(cx);

        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(1), window, cx);
        });
        settle(cx);
        assert!(cx.debug_bounds("panel-side-chat").is_none());
        assert_eq!(input.read_with(cx, |input, _| input.value()), "");

        shell.update_in(cx, |shell, window, cx| {
            shell.navigate_to(Place::Thread(PARENT), window, cx);
        });
        settle(cx);
        assert!(cx.debug_bounds("panel-side-chat").is_none());
        click("open-panel-side-chat", cx);
        assert!(cx.debug_bounds("panel-side-chat").is_some());
        assert_eq!(input.read_with(cx, |input, _| input.value()), "half a");
    }

    fn side_words_after_a_visit(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
        for chat in [1, PARENT] {
            shell.update_in(cx, |shell, window, cx| {
                shell.navigate_to(Place::Thread(chat), window, cx);
            });
            settle(cx);
        }
        shell.read_with(cx, |shell, cx| {
            shell.side_reply.read(cx).value().to_string()
        })
    }

    fn write_aside(shell: &Entity<Shell>, words: &str, cx: &mut VisualTestContext) {
        let input = shell.read_with(cx, |shell, _| shell.side_reply.clone());
        cx.update(|window, cx| {
            input.update(cx, |input, cx| input.insert(words.to_owned(), window, cx));
        });
        settle(cx);
    }

    #[gpui::test]
    fn words_written_before_the_side_chat_starts_stay_in_it(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        write_aside(&shell, "half a", cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.ask_from_composer(QUESTION.into(), window, cx);
        });
        settle(cx);
        assert_eq!(side_words_after_a_visit(&shell, cx), "half a");
    }

    #[gpui::test]
    fn starting_over_keeps_the_words_you_were_writing(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        ask_aside(&shell, cx);
        write_aside(&shell, "half a", cx);
        shell.update_in(cx, |shell, window, cx| shell.start_over(window, cx));
        settle(cx);
        assert_eq!(side_words_after_a_visit(&shell, cx), "half a");
    }

    #[gpui::test]
    fn an_edited_side_chat_message_survives_looking_at_another_chat(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        let visit = |chat, cx: &mut VisualTestContext| {
            shell.update_in(cx, |shell, window, cx| {
                shell.navigate_to(Place::Thread(chat), window, cx);
            });
            settle(cx);
        };
        let written = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, cx| shell.side_reply.read(cx).value())
        };
        shell.update_in(cx, |shell, window, cx| {
            let side_chat = shell.thread_mut(id).expect("the side chat");
            let turn = side_chat.last_turn().expect("a turn");
            turn.live.end = Some(crate::live::End::Done);
            shell.edit_message(id, 0, window, cx);
        });
        assert_eq!(written(cx), QUESTION);
        visit(1, cx);
        visit(PARENT, cx);
        assert_eq!(written(cx), QUESTION);

        shell.update_in(cx, |shell, window, cx| shell.end_edit(id, window, cx));
        visit(1, cx);
        visit(PARENT, cx);
        assert_eq!(written(cx), "");
    }

    #[gpui::test]
    fn the_hidden_packet_never_shows_and_a_plan_reads_as_a_reply(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        shell.update(cx, |shell, _| {
            let side_chat = shell.thread_mut(id).expect("the side chat");
            side_chat.entries.clear();
            side_chat.send_failed(crate::live::Trouble::not_sent(""));
        });
        let text = |text: &str| MessageInput::Text {
            text: RequiredText::new(text).expect("some text"),
        };
        deliver(
            &shell,
            id,
            ThreadEventBody::MessageQueued {
                message_id: kratos_protocol::MessageId::new("m".into()),
                input: vec![text("[Kratos side chat]"), text(QUESTION)],
                origin: MessageOrigin::SideChat {
                    parent: remote("t"),
                },
            },
            cx,
        );
        let turn_id = TurnId::new("turn".into());
        deliver(
            &shell,
            id,
            ThreadEventBody::ItemCompleted {
                turn_id,
                item: AgentItem::Plan {
                    id: "plan".into(),
                    text: "Because callers use it.".into(),
                },
                reason: None,
            },
            cx,
        );
        shell.read_with(cx, |shell, _| {
            let side_chat = shell.thread(id).expect("the side chat");
            assert!(matches!(
                &side_chat.entries[0],
                Entry::You { text, .. } if text.as_ref() == QUESTION
            ));
            assert!(side_chat.plan().is_none());
        });
    }

    #[gpui::test]
    fn a_waiting_side_chat_opens_beside_its_chat(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        shell.update_in(cx, |shell, window, cx| {
            let side_chat = shell.thread_mut(id).expect("the side chat");
            side_chat.entries.push(Entry::Agent(Turn::live()));
            shell.navigate_to(Place::Thread(1), window, cx);
        });
        settle(cx);
        deliver(
            &shell,
            id,
            ThreadEventBody::QuestionAsked {
                question: Question {
                    id: QuestionId::new("q".into()),
                    turn_id: TurnId::new("turn".into()),
                    items: vec![sample_item("which", "Which API?", &["Old", "New"])],
                    blocking: true,
                    asked_in: kratos_protocol::AskedIn::Request,
                },
            },
            cx,
        );
        let waiting = shell.update_in(cx, |shell, window, cx| {
            shell.title_bar_props(window, cx).waiting
        });
        assert!(matches!(waiting, Waiting::Threads { count: 1, .. }));
        click("waiting", cx);
        shell.read_with(cx, |shell, _| {
            assert!(shell.place() == Place::Thread(PARENT));
            assert!(
                shell
                    .side_chat_on_screen()
                    .is_some_and(|side_chat| side_chat.id == id)
            );
        });
        assert!(
            cx.debug_bounds("question-box").is_some(),
            "the side chat's question is asked where you type"
        );
    }

    #[gpui::test]
    fn promoting_opens_the_side_chat_as_its_own_thread(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        click("side-chat-promote", cx);
        wait_until(&shell, cx, |shell| shell.place() == Place::Thread(id));
        assert_eq!(engine.sent_to("/api/threads/side/promote").len(), 1);
        shell.read_with(cx, |shell, _| {
            let thread = shell.thread(id).expect("the promoted thread");
            assert!(!thread.defaults.plan);
            assert!(shell.threads.parent_of(id).is_none());
            assert!(shell.threads.side_chat_about(PARENT).is_none());
            assert!(shell.threads.listed().any(|thread| thread.id == id));
        });
    }

    const BRING: &str = "/api/threads/side/bring-into-main";

    fn brought_back() -> ThreadEventBody {
        ThreadEventBody::MessageQueued {
            message_id: kratos_protocol::MessageId::new("brought".into()),
            input: vec![MessageInput::Text {
                text: RequiredText::new("Question: Why?\n\nAnswer: Callers use it.").unwrap(),
            }],
            origin: MessageOrigin::FromSideChat {
                side_chat: remote("side"),
            },
        }
    }

    #[gpui::test]
    fn the_header_offers_all_three_ways_on_even_in_a_narrow_panel(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        ask_aside(&shell, cx);
        shell.update(cx, |shell, cx| {
            shell.panes.column_width = side_panel::NARROWEST;
            cx.notify();
        });
        settle(cx);
        let panel = cx.debug_bounds("side-panel").expect("the panel is open");
        for button in [
            "side-chat-bring-into-main",
            "side-chat-promote",
            "side-chat-start-over",
        ] {
            let place = cx.debug_bounds(button).expect(button);
            assert!(place.left() >= panel.left(), "{button} leaves the panel");
            assert!(place.right() <= panel.right(), "{button} leaves the panel");
        }
    }

    #[gpui::test]
    fn a_side_chat_shows_only_its_own_turns(cx: &mut TestAppContext) {
        let (shell, _engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        shell.read_with(cx, |shell, _| {
            let parent = shell.thread(PARENT).expect("the parent");
            assert!(parent.entries.len() > 2, "the parent has turns to clone");
            assert!(matches!(
                shell.thread(id).expect("the side chat").entries.as_slice(),
                [Entry::You { text, .. }, Entry::Agent(turn)]
                    if text.as_ref() == QUESTION && turn.live.parts.is_empty()
            ));
        });
        assert!(cx.debug_bounds("takeover").is_none(), "no divider");
    }

    #[gpui::test]
    fn bringing_it_back_closes_the_side_chat_and_shows_a_card(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        write_aside(&shell, "half a", cx);
        click("side-chat-bring-into-main", cx);
        wait_until(&shell, cx, |shell| shell.thread(id).is_none());
        settle(cx);
        assert_eq!(engine.sent_to(BRING).len(), 1);
        assert!(engine.sent_to("/api/threads/side/archive").is_empty());
        assert!(cx.debug_bounds("panel-side-chat").is_none());
        assert!(cx.debug_bounds("side-chat").is_none());

        deliver(&shell, PARENT, brought_back(), cx);
        shell.update(cx, |shell, cx| {
            shell.show_newest();
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("from-side-chat").is_some());
        shell.read_with(cx, |shell, _| {
            let parent = shell.thread(PARENT).expect("the parent");
            assert_eq!(parent.unsent_side_chat, "half a");
            assert!(matches!(
                parent.entries.last(),
                Some(Entry::FromSideChat(text))
                    if text.as_ref() == "Question: Why?\n\nAnswer: Callers use it."
            ));
        });
    }

    #[gpui::test]
    fn a_refused_bring_back_keeps_the_side_chat_and_says_why(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        let why = "This side chat has nothing to bring back yet.";
        engine.answer(BRING, 409, &serde_json::json!({ "error": why }));
        click("side-chat-bring-into-main", cx);
        wait_until(&shell, cx, |shell| {
            let turn = shell.thread(id).and_then(|thread| thread.turns().last());
            turn.is_some_and(|turn| {
                turn.live.parts.iter().any(
                    |part| matches!(part, Part::Trouble(trouble) if trouble.said.contains(why)),
                )
            })
        });
        assert!(cx.debug_bounds("panel-side-chat").is_some());
    }

    fn double_click(selector: &'static str, cx: &mut VisualTestContext) {
        let place = cx.debug_bounds(selector).expect(selector);
        cx.update(|window, cx| {
            for click_count in [1, 2] {
                let down = MouseDownEvent {
                    position: place.center(),
                    button: MouseButton::Left,
                    click_count,
                    ..MouseDownEvent::default()
                };
                let up = MouseUpEvent {
                    position: place.center(),
                    button: MouseButton::Left,
                    click_count,
                    ..MouseUpEvent::default()
                };
                window.dispatch_event(PlatformInput::MouseDown(down), cx);
                window.dispatch_event(PlatformInput::MouseUp(up), cx);
            }
        });
    }

    #[gpui::test]
    fn a_double_click_brings_the_side_chat_back_once(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        let asked = |shell: &Shell| {
            let side_chat = shell.thread(id).expect("the side chat");
            side_chat.backend.bring_back
        };
        engine.answer(BRING, 409, &serde_json::json!({ "error": "Not yet." }));
        double_click("side-chat-bring-into-main", cx);
        assert_eq!(
            shell.read_with(cx, |shell, _| asked(shell)),
            BringBack::OnItsWay
        );
        wait_until(&shell, cx, |shell| asked(shell) == BringBack::NotAsked);
        settle(cx);
        assert_eq!(engine.sent_to(BRING).len(), 1);

        click("side-chat-bring-into-main", cx);
        wait_until(&shell, cx, |_| engine.sent_to(BRING).len() == 2);
    }

    #[gpui::test]
    fn the_button_is_off_while_the_side_chat_is_on_its_way(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        shell.update(cx, |shell, cx| {
            shell.set_bring_back(id, BringBack::OnItsWay);
            cx.notify();
        });
        settle(cx);
        assert!(cx.debug_bounds("side-chat-bringing").is_some());
        click("side-chat-bringing", cx);
        assert!(engine.sent_to(BRING).is_empty());
    }

    #[gpui::test]
    fn a_side_chat_can_be_brought_back_after_the_engine_was_away(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        shell.update_in(cx, |shell, window, cx| {
            let connected = std::mem::replace(&mut shell.engine, EngineConnection::new());
            shell.bring_into_main(window, cx);
            shell.engine = connected;
            cx.notify();
        });
        settle(cx);
        click("side-chat-bring-into-main", cx);
        wait_until(&shell, cx, |shell| shell.thread(id).is_none());
        assert_eq!(engine.sent_to(BRING).len(), 1);
    }

    #[gpui::test]
    fn starting_over_closes_the_old_side_chat(cx: &mut TestAppContext) {
        let (shell, engine, cx) = with_engine(cx);
        let id = ask_aside(&shell, cx);
        click("side-chat-start-over", cx);
        shell.read_with(cx, |shell, _| {
            assert!(shell.thread(id).is_none());
            assert!(shell.side_chat().is_none());
        });
        assert!(cx.debug_bounds("side-chat").is_some());
        wait_until(&shell, cx, |_| {
            !engine.sent_to("/api/threads/side/archive").is_empty()
        });
    }
}
