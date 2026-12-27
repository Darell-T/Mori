use std::{rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, ElementId, Entity, Focusable,
    InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_base::input::{InputEvent, TextareaState};

use super::{CopyFeedback, Shell, live_link::Runner};
use crate::{
    access::Access,
    agent::{self, Act, Answer, Turn},
    assets::Icon,
    attached,
    block_row::MessageBox,
    composer::{ComposerControls, SendButton, attachment},
    live_line::WorkingIcon,
    picker::Choice,
    theme,
    thread_view::title_from,
    threads::{Entry, Place, QueuedMessage, ReplyMode, Thread, ThreadId},
    ui,
    viewer::Pictures,
};

pub(super) const REPLY_HINT: &str = "Reply, or steer the agent while it works";
const COPIED_FEEDBACK_DURATION: Duration = Duration::from_millis(1500);

impl Shell {
    fn has_message(&self, cx: &Context<Self>) -> bool {
        let text = self.active_input().read(cx).value();
        !text.trim().is_empty() || !self.attached_files().is_empty()
    }

    pub(super) fn sync_blocks(&self, cx: &mut Context<Self>) {
        let message_box = match self.place() {
            Place::Home if self.has_message(cx) => MessageBox::BeingFilled,
            Place::Home => MessageBox::Empty,
            Place::Thread(_) | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                MessageBox::OffScreen
            }
        };
        let defaults = self.current().map_or(self.defaults, |chat| chat.defaults);
        let agent = self.appearance.agent_colors.rgb(defaults.model.maker);
        self.blocks
            .update(cx, |blocks, _| blocks.follow(message_box, agent));
        let icon = if self.blocks.read(cx).is_becoming_icon() {
            WorkingIcon::OnItsWay
        } else {
            WorkingIcon::Here
        };
        self.live_line
            .update(cx, |line, _| line.wait_for_icon(icon));
    }

    pub(super) fn take_message(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<QueuedMessage> {
        let input = self.active_input().clone();
        let text: SharedString = input.read(cx).value().trim().to_owned().into();
        if !self.has_message(cx) {
            return None;
        }
        input.update(cx, |state, cx| state.clean(window, cx));
        let files = std::mem::take(self.attached_files_mut());
        self.keep_draft(cx);
        Some((text, files))
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.current().map(|thread| thread.id)
            && self.deny_with_message(id, window, cx)
        {
            return;
        }
        let Some((text, files)) = self.take_message(window, cx) else {
            return;
        };
        match self.place() {
            Place::Thread(id) => {
                if self.answer_with_message(id, &text, &files, cx) {
                    return;
                }
                self.send_to_thread(id, text, files, cx);
            }
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                self.start_new_thread(text, files, window, cx);
            }
        }
        self.show_newest();
        cx.notify();
    }

    fn start_new_thread(
        &mut self,
        text: SharedString,
        files: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.threads.new_id();
        let title = if text.is_empty() {
            files
                .first()
                .map(|file| attached::label(file))
                .unwrap_or_default()
        } else {
            title_from(&text)
        };
        let mut thread = Thread::new(id, title, self.defaults.model);
        thread.defaults = self.defaults;
        thread.workspace = self.environment.read(cx).workspace_target();
        let runner = self.runner(&thread);
        let should_send = append_message(&mut thread, text, files, runner);
        self.threads.add_first(thread);
        if should_send {
            self.send_live(id, cx);
        }
        let left = self.place();
        self.blocks.update(cx, |blocks, cx| blocks.become_icon(cx));
        self.tabs.front_mut().replace(Place::Thread(id));
        self.arrive_from(left, window, cx);
        self.reply.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn send_to_thread(
        &mut self,
        id: ThreadId,
        text: SharedString,
        files: Vec<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let Some(runner) = self.thread(id).map(|thread| self.runner(thread)) else {
            return;
        };
        let should_send = self
            .thread_mut(id)
            .is_some_and(|thread| append_message(thread, text, files, runner));
        if should_send {
            self.send_live(id, cx);
        }
    }

    fn stop_active_turn(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.current().map(|thread| thread.id) {
            self.stop_live(id, cx);
        }
        if let Some(turn) = self.current_mut().and_then(Thread::last_turn) {
            turn.stop();
        }
    }

    fn send_queued_now(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            return;
        };
        let Some((text, files)) = thread.reply_mode.pop_queued(index) else {
            return;
        };
        if let Some(turn) = thread.last_turn() {
            turn.stop();
        }
        let id = thread.id;
        self.stop_live(id, cx);
        self.send_to_thread(id, text, files, cx);
        self.show_newest();
    }

    pub(super) fn handle_entry_action(
        &mut self,
        entry_index: usize,
        action: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.current().map(|thread| thread.id) {
            self.act_in_thread(id, (entry_index, action), window, cx);
        }
    }

    pub(super) fn act_in_thread(
        &mut self,
        id: ThreadId,
        (entry_index, action): (usize, Act),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Act::OpenLink(link) => self.open_link(link, cx),
            Act::SeePictures(pictures) => self.see_pictures(pictures, window, cx),
            Act::CopyText { key, text } => self.copy_text(key, text.to_string(), cx),
            Act::Copy => self.copy_entry(entry_index, cx),
            Act::Edit => self.edit_message(entry_index, window, cx),
            Act::Retry => self.retry_turn(entry_index, cx),
            Act::TakeBack(question) => self.take_back_answer(id, &question, cx),
            Act::Answer(Answer::Deny) => self.deny_with_note(id, entry_index, window, cx),
            Act::Toggle(_) | Act::Fold | Act::Answer(_) => {
                self.handle_turn_action(id, entry_index, action, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn copy_selection(&self, cx: &mut Context<Self>) -> bool {
        let Some(thread) = self.current().filter(|thread| thread.selection.has_text()) else {
            return false;
        };
        let passages = crate::thread_view::passages(thread, &self.panes.file_links);
        let copied = thread.selection.copied_from(&passages);
        cx.write_to_clipboard(ClipboardItem::new_string(copied));
        true
    }

    fn copy_entry(&mut self, entry_index: usize, cx: &mut Context<Self>) {
        let text = match self
            .current()
            .and_then(|thread| thread.entries.get(entry_index))
        {
            Some(Entry::You { text, .. }) => text.to_string(),
            Some(Entry::Agent(turn)) => turn.text(),
            None => return,
        };
        self.copy_text(agent::copy_key(entry_index), text, cx);
    }

    fn retry_turn(&mut self, entry_index: usize, cx: &mut Context<Self>) {
        let Some(id) = self.current().map(|thread| thread.id) else {
            return;
        };
        let Some(runner) = self.thread(id).map(|thread| self.runner(thread)) else {
            return;
        };
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        thread.reply_mode.clear_editing();
        let has_prompt = entry_index
            .checked_sub(1)
            .is_some_and(|prev| matches!(thread.entries.get(prev), Some(Entry::You { .. })));
        if !has_prompt {
            return;
        }
        thread.entries.truncate(entry_index);
        let sends = push_agent_turn(thread, runner);
        if sends {
            self.send_live(id, cx);
        }
    }

    pub(super) fn answer_waiting(&mut self, id: ThreadId, answer: Answer, cx: &mut Context<Self>) {
        let Some(entry_index) = self.thread(id).and_then(|thread| {
            thread
                .entries
                .iter()
                .rposition(|entry| matches!(entry, Entry::Agent(_)))
        }) else {
            return;
        };
        self.handle_turn_action(id, entry_index, Act::Answer(answer), cx);
    }

    fn handle_turn_action(
        &mut self,
        id: ThreadId,
        entry_index: usize,
        action: Act,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        let Some(Entry::Agent(turn)) = thread.entries.get_mut(entry_index) else {
            return;
        };
        match action {
            Act::Toggle(step) => turn.toggle(step),
            Act::Fold => turn.fold_or_unfold(),
            Act::Answer(answer) => {
                let request = turn.live_request();
                self.answer_live(request, answer, cx);
            }
            _ => {}
        }
    }

    fn copy_text(&mut self, key: SharedString, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let clear = cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(COPIED_FEEDBACK_DURATION)
                .await;
            shell
                .update(cx, |shell, cx| {
                    shell.copied = CopyFeedback::None;
                    cx.notify();
                })
                .ok();
        });
        self.copied = CopyFeedback::Copied { key, _clear: clear };
    }

    fn edit_message(&mut self, entry_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            return;
        };
        if thread.is_busy() || !thread.reply_mode.queued().is_empty() {
            return;
        }
        let Some(Entry::You { text, .. }) = thread.entries.get(entry_index) else {
            return;
        };
        let text = text.clone();
        thread.reply_mode = ReplyMode::Editing(entry_index);
        self.reply.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.focus(window, cx);
        });
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.current_mut() {
            thread.reply_mode.clear_editing();
        }
        self.reply.update(cx, |state, cx| state.clean(window, cx));
    }

    pub(super) fn apply_model_choice(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let defaults = match self.place() {
            Place::Thread(id) => {
                let Some(thread) = self.threads.get_mut(id) else {
                    return;
                };
                &mut thread.defaults
            }
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                &mut self.defaults
            }
        };
        match choice {
            Choice::Model(selected) => defaults.set_model(selected),
            Choice::Effort(selected) => defaults.set_effort(selected),
        }
        if !matches!(self.place(), Place::Thread(_)) {
            self.schedule_save(cx);
        }
    }

    pub(super) fn set_access(&mut self, access: Access, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            self.defaults.access = access;
            self.schedule_save(cx);
            return;
        };
        thread.defaults.access = access;
    }

    pub(super) fn set_plan(&mut self, enabled: bool, cx: &mut Context<Self>) {
        match self.current_mut() {
            Some(thread) => thread.defaults.plan = enabled,
            None => {
                self.defaults.plan = enabled;
                self.schedule_save(cx);
            }
        }
    }

    pub(super) fn composer_controls(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> ComposerControls {
        let input = self.active_input();
        let has_text = self.has_message(cx);
        let working = self.current().is_some_and(Thread::is_busy);
        let button = if has_text {
            SendButton::Send
        } else if working {
            SendButton::Stop
        } else {
            SendButton::Disabled
        };
        let attachments = self
            .attached_files()
            .iter()
            .enumerate()
            .map(|(index, reference)| {
                attachment(
                    reference,
                    index,
                    Self::action(cx, move |shell, window, cx| {
                        let pictures = Pictures::opened_at(index, shell.attached_files());
                        shell.see_pictures(pictures, window, cx);
                    }),
                    Self::action(cx, move |shell, _, _| {
                        if index < shell.attached_files().len() {
                            shell.attached_files_mut().remove(index);
                        }
                    }),
                )
            })
            .collect();
        let drop_shell = cx.weak_entity();
        let paste_shell = cx.weak_entity();
        ComposerControls {
            focused: input.focus_handle(cx).is_focused(window),
            button,
            send: Self::action(cx, Self::send),
            stop: Self::action(cx, |shell, _, cx| shell.stop_active_turn(cx)),
            attach: Self::action(cx, |shell, window, cx| shell.attach(window, cx)),
            picker: self.picker.clone(),
            access: self.access_picker.clone(),
            context: self
                .current()
                .and_then(|thread| thread.context.fraction())
                .unwrap_or(0.),
            attachments,
            drop: Rc::new(move |paths: &gpui::ExternalPaths, _, cx| {
                drop_shell
                    .update(cx, |shell, cx| shell.take_paths(paths.paths(), cx))
                    .ok();
            }),
            paste: Rc::new(move |_, cx| {
                paste_shell
                    .update(cx, |shell, cx| shell.paste_files(cx))
                    .unwrap_or(false)
            }),
        }
    }

    pub(super) fn composer_banner(
        &self,
        thread: &Thread,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        match &thread.reply_mode {
            ReplyMode::Editing(_) => Some(edit_banner(cx)),
            ReplyMode::Queue(queued) if !queued.is_empty() => Some(queued_banner(queued, cx)),
            ReplyMode::Normal | ReplyMode::Queue(_) => self.hidden_question_line(thread, cx),
        }
    }
}

pub(super) fn note_line(
    text: SharedString,
    id: &'static str,
    label: &'static str,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    banner_row()
        .child(div().flex_1().min_w_0().truncate().child(text))
        .child(
            banner_button(id, label)
                .debug_selector(move || id.to_owned())
                .on_click(move |_, window, cx| on_press(window, cx)),
        )
}

fn edit_banner(cx: &Context<Shell>) -> AnyElement {
    banner_row()
        .child(Icon::PEN.render(13., theme::text_muted()))
        .child(
            div()
                .flex_1()
                .child("Editing a message. Sending replaces it and what came after."),
        )
        .child(banner_button("cancel-edit", "Cancel").on_click(cx.listener(
            |shell, _, window, cx| {
                shell.cancel_edit(window, cx);
                cx.notify();
            },
        )))
        .into_any_element()
}

fn queued_banner(queued: &[QueuedMessage], cx: &Context<Shell>) -> AnyElement {
    let rows = queued.iter().enumerate().map(|(index, (text, _))| {
        banner_row()
            .child(Icon::CORNER.render(13., theme::text_muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text_soft())
                    .child(text.clone()),
            )
            .child(
                banner_button(("send-now", index), "Send now")
                    .on_click(cx.listener(move |shell, _, _, cx| shell.send_queued_now(index, cx))),
            )
            .child(
                banner_button(("unqueue", index), "")
                    .child(Icon::X.render(11., theme::text_muted()))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(thread) = shell.current_mut() {
                            thread.reply_mode.pop_queued(index);
                        }
                        cx.notify();
                    })),
            )
    });
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(rows)
        .into_any_element()
}

pub(super) fn composer_input(
    rows: (usize, usize),
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> Entity<TextareaState> {
    let input = cx.new(|cx| ui::textarea(rows, placeholder, window, cx).submit_on_enter(true));
    cx.subscribe_in(
        &input,
        window,
        |shell, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => shell.send(window, cx),
            InputEvent::Change => {
                shell.keep_draft(cx);
                shell.get_agent_ready(cx);
                if let Some(id) = shell.current().map(|thread| thread.id) {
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

pub(super) fn append_message(
    thread: &mut Thread,
    text: SharedString,
    files: Vec<SharedString>,
    runner: Runner,
) -> bool {
    if let Some(edit_index) = thread.reply_mode.take_editing() {
        thread.entries.truncate(edit_index);
    } else if thread.is_busy() {
        thread.reply_mode.enqueue((text, files));
        return false;
    }
    thread.when = "now";
    thread.entries.push(Entry::You { text, files });
    push_agent_turn(thread, runner)
}

fn push_agent_turn(thread: &mut Thread, runner: Runner) -> bool {
    let mut turn = Turn::live();
    match runner {
        Runner::Engine => {
            thread.entries.push(Entry::Agent(turn));
            true
        }
        Runner::Missing(reason) => {
            turn.live.fail(reason);
            thread.entries.push(Entry::Agent(turn));
            false
        }
    }
}

fn banner_row() -> Div {
    div()
        .h(px(34.))
        .pl(px(12.))
        .pr(px(4.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::surface(0.85))
        .text_size(px(12.5))
        .text_color(theme::text_muted())
}

fn banner_button(id: impl Into<ElementId>, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(26.))
        .px(px(9.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .child(label)
}
