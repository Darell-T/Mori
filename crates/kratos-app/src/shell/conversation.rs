use std::{rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, ElementId, Entity, Focusable,
    InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_base::input::{InputEvent, TextareaState};

use super::{CopyFeedback, Shell, connecting::ModelPick, live_link::Runner};
use crate::{
    access::Access,
    agent::{self, Act, Answer, Turn},
    assets::Icon,
    attached,
    composer::{
        Attaching, ComposerControls, QuotaItem, QuotaKind, QuotaStrip, SendButton, attachment,
    },
    mention,
    picker::Choice,
    side_panel::PanelTab,
    theme,
    thread_view::title_from,
    threads::{Entry, OwnLimit, Place, QueuedMessage, Thread, ThreadId, WorkspaceTarget},
    ui, usage,
    viewer::Pictures,
};

pub(super) const REPLY_HINT: &str = "Reply, or steer the agent while it works";
const COPIED_FEEDBACK_DURATION: Duration = Duration::from_millis(1500);

impl Shell {
    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dictation = super::Dictation::Idle;
        cx.notify();
        if let Some(question) = self.asked_aside(cx) {
            self.ask_from_composer(question, window, cx);
            return;
        }
        if self.switch_advisor_from_composer(window, cx) {
            return;
        }
        if let Some(id) = self.current().map(|thread| thread.id)
            && self.deny_with_message(id, window, cx)
        {
            return;
        }
        if self.current().is_none() {
            self.send_new_thread(window, cx);
            return;
        }
        let Some((text, files)) = self.take_message(window, cx) else {
            return;
        };
        if let Some(id) = self.current().map(|thread| thread.id) {
            if self.answer_with_message(id, &text, &files, cx) {
                return;
            }
            self.send_to_thread(id, text, files, cx);
            self.end_edit(id, window, cx);
        }
        self.show_newest();
    }

    pub(super) fn send_new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.new_thread.message.read(cx).value();
        if let Some(command) = mention::command_in(&typed) {
            self.new_thread.keep_command(command, cx);
            cx.notify();
            return;
        }
        let Some(workspace) = self.environment.read(cx).workspace_target() else {
            if self.has_message(cx) {
                self.new_thread.send_when_project_is_checked(cx);
                cx.notify();
            }
            return;
        };
        let Some(message) = self.take_message(window, cx) else {
            return;
        };
        self.start_new_thread(message, workspace, window, cx);
        self.show_newest();
        cx.notify();
    }

    fn has_message(&self, cx: &Context<Self>) -> bool {
        let text = self.active_input().read(cx).value();
        !text.trim().is_empty() || !self.attached_files().is_empty()
    }

    pub(super) fn send_after_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_unchanged = self.new_thread.is_waiting(cx);
        self.new_thread.stop_waiting();
        if is_unchanged {
            self.send_new_thread(window, cx);
        }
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
        let (text, skills) = self.point_at_mentions(&input, &text);
        let mut files = std::mem::take(self.attached_files_mut());
        files.extend(skills);
        self.keep_draft(cx);
        Some((text, files))
    }

    fn start_new_thread(
        &mut self,
        (text, files): QueuedMessage,
        workspace: WorkspaceTarget,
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
        let model = self.defaults.model;
        let mut thread = Thread::new(id, title, model);
        thread.defaults = self.defaults;
        if let Some(limit) = self.new_thread.limit_for(model) {
            thread.backend.own_limit = OwnLimit::SetFor {
                model: model.engine_name.unwrap_or_default().to_owned(),
                limit,
            };
        }
        self.new_thread.limit = None;
        thread.workspace = workspace;
        let runner = self.runner(&thread);
        let should_send = append_message(&mut thread, text, files, runner);
        self.threads.add_first(thread);
        if should_send {
            self.send_live(id, cx);
        }
        let left = self.place();
        if left == Place::Home && self.mode == super::RunMode::Live && !cx.reduce_motion() {
            let viewport_h = f32::from(window.viewport_size().height);
            let from_y = -(viewport_h * 0.34).clamp(140., 340.);
            self.composer_glide = crate::motion::ComposerGlide::start(from_y);
        }
        self.tabs.front_mut().replace(Place::Thread(id));
        self.arrive_from(left, window, cx);
        self.reply
            .update(cx, |state, cx| crate::text_box::type_in(state, window, cx));
    }

    fn send_queued_now(&mut self, id: ThreadId, index: usize, cx: &mut Context<Self>) {
        let Some((text, files)) = self
            .thread_mut(id)
            .and_then(|thread| thread.reply_mode.pop_queued(index))
        else {
            return;
        };
        self.stop_turn(id, cx);
        self.send_to_thread(id, text, files, cx);
        if let Some(thread) = self.thread(id) {
            thread.transcript.scroll_to_bottom();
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
            Act::OpenLink(_)
            | Act::OpenSnippet { .. }
            | Act::SeePictures(_)
            | Act::OpenHelper(_) => {
                self.open_from_chat(action, window, cx);
            }
            Act::CopyText { key, text } => self.copy_text(id, key, text.to_string(), cx),
            Act::Copy => self.copy_entry(id, entry_index, cx),
            Act::Edit => self.edit_message(id, entry_index, window, cx),
            Act::Retry => self.retry_turn(id, entry_index, cx),
            Act::TakeBack(question) => self.take_back_answer(id, &question, cx),
            Act::Answer(Answer::Deny) => self.deny_with_note(id, entry_index, window, cx),
            Act::Proof(act) => self.act_on_proof(id, entry_index, act, window, cx),
            Act::Tests(act) => self.act_on_tests(id, act, cx),
            Act::OpenPlan | Act::Review(_) | Act::Toggle(_) | Act::Fold | Act::Answer(_) => {
                self.act_on_turn(id, entry_index, action, cx)
            }
        }
        cx.notify();
    }

    fn open_from_chat(&mut self, action: Act, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Act::OpenLink(link) => self.open_link(link, cx),
            Act::OpenSnippet { link, snippet } => self.open_snippet(link, &snippet, cx),
            Act::SeePictures(pictures) => self.see_pictures(pictures, window, cx),
            Act::OpenHelper(helper) => self.show_helpers(PanelTab::Helper(helper), window, cx),
            _ => {}
        }
    }

    pub(super) fn copy_selection(&self, cx: &mut Context<Self>) -> bool {
        let Some(thread) = [self.current(), self.chat_on_panel_screen()]
            .into_iter()
            .flatten()
            .find(|thread| thread.selection.has_text())
        else {
            return false;
        };
        let files = self.panes.file_links.here();
        let passages = crate::thread_view::passages(thread, files, &self.panes.folder);
        let copied = thread.selection.copied_from(&passages);
        cx.write_to_clipboard(ClipboardItem::new_string(copied));
        true
    }

    fn copy_entry(&mut self, id: ThreadId, entry_index: usize, cx: &mut Context<Self>) {
        let text = match self
            .thread(id)
            .and_then(|thread| thread.entries.get(entry_index))
        {
            Some(Entry::You { text, .. }) => text.to_string(),
            Some(Entry::Agent(turn)) => turn.text(),
            Some(Entry::TookOver(_)) | None => return,
        };
        self.copy_text(id, agent::copy_key(entry_index), text, cx);
    }

    pub(super) fn retry_turn(&mut self, id: ThreadId, entry_index: usize, cx: &mut Context<Self>) {
        let Some(runner) = self.thread(id).map(|thread| self.runner(thread)) else {
            return;
        };
        let Some(thread) = self.thread_mut(id) else {
            return;
        };
        if !thread.can_go_again() {
            return;
        }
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
        let request = self
            .thread(id)
            .and_then(|thread| thread.turns().next_back())
            .and_then(Turn::live_request);
        self.answer_live(request, answer, cx);
    }

    fn act_on_turn(
        &mut self,
        id: ThreadId,
        entry_index: usize,
        action: Act,
        cx: &mut Context<Self>,
    ) {
        let turn = self
            .thread_mut(id)
            .and_then(|thread| thread.entries.get_mut(entry_index));
        match (action, turn) {
            (Act::OpenPlan, _) => self.show_tab(PanelTab::Plan),
            (Act::Review(act), _) => self.act_on_review(id, entry_index, act, cx),
            (Act::Toggle(step), Some(Entry::Agent(turn))) => {
                turn.toggle(step);
                self.keep_the_work_in_view(id, entry_index);
            }
            (Act::Fold, Some(Entry::Agent(turn))) => {
                turn.fold_or_unfold();
                self.keep_the_work_in_view(id, entry_index);
            }
            (Act::Answer(answer), Some(Entry::Agent(turn))) => {
                let request = turn.live_request();
                self.answer_live(request, answer, cx);
            }
            _ => {}
        }
    }

    fn keep_the_work_in_view(&self, id: ThreadId, entry_index: usize) {
        let Some(thread) = self.thread(id) else {
            return;
        };
        let works = matches!(
            thread.entries.get(entry_index),
            Some(Entry::Agent(turn)) if turn.is_working()
        );
        if works && thread.transcript.is_at_end() {
            thread.transcript.scroll_to_bottom();
        }
    }

    fn copy_text(
        &mut self,
        thread: ThreadId,
        key: SharedString,
        text: String,
        cx: &mut Context<Self>,
    ) {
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
        self.copied = CopyFeedback::Copied {
            thread,
            key,
            _clear: clear,
        };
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
                if matches!(choice, Choice::Model(_)) {
                    self.model_pick = ModelPick::Yours;
                }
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
        let has_text =
            !input.read(cx).value().trim().is_empty() || !self.attached_files().is_empty();
        let button = if self.new_thread.is_waiting(cx) {
            SendButton::Waiting
        } else {
            send_button(has_text, self.current())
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
                        let files = shell.attached_files_mut();
                        if index < files.len() {
                            files.remove(index);
                        }
                    }),
                )
            })
            .collect();
        let drop_shell = cx.weak_entity();
        let paste_shell = cx.weak_entity();
        ComposerControls {
            focused: input.focus_handle(cx).is_focused(window),
            microphone: self.microphone(input, cx),
            button,
            send: Self::action(cx, Self::send),
            stop: Self::action(cx, |shell, _, cx| {
                if let Some(id) = shell.current().map(|thread| thread.id) {
                    shell.stop_turn(id, cx);
                }
            }),
            attaching: Attaching::Files(Self::action(cx, |shell, _, cx| shell.attach(cx))),
            picker: self.picker.clone(),
            access: self.access_picker.clone(),
            context: self.context_meter.clone(),
            review: self.review_slot(),
            attachments,
            mentions: self.shown_mentions(input, window, cx),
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
            quota: self.build_quota_strip(cx),
        }
    }

    fn build_quota_strip(&self, cx: &Context<Self>) -> QuotaStrip {
        use crate::saved::ComposerQuota;
        if self.appearance.composer_quota != ComposerQuota::Shown {
            return QuotaStrip::Hidden;
        }
        let model = self
            .current()
            .map_or(self.defaults.model, |thread| thread.in_charge().model);
        let sub = usage::subscription(model.subscription, cx);
        let Some(plan) = sub else {
            return QuotaStrip::Hidden;
        };
        let (session, weekly) = plan.limits_for(model);
        let mut items = Vec::new();
        if let Some(limit) = session {
            items.push(QuotaItem {
                kind: QuotaKind::Session,
                limit: limit.clone(),
            });
        }
        if let Some(limit) = weekly {
            items.push(QuotaItem {
                kind: QuotaKind::Weekly,
                limit: limit.clone(),
            });
        }
        if items.is_empty() {
            QuotaStrip::Hidden
        } else {
            QuotaStrip::Shown(items)
        }
    }

    pub(super) fn composer_banner(
        &self,
        thread: &Thread,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let queued = thread.reply_mode.queued();
        let is_editing = thread.reply_mode.is_editing();
        let line = if queued.is_empty() {
            self.hidden_question_line(thread, cx)
                .filter(|_| !is_editing)
        } else {
            Some(queued_banner(thread.id, queued, cx))
        };
        let rows: Vec<AnyElement> = [
            is_editing.then(|| edit_banner(thread.id, cx)),
            line,
            self.takeover_pill(thread, cx),
            self.alert_in(thread, cx),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!rows.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(rows)
                .into_any_element()
        })
    }
}

pub(super) fn send_button(has_text: bool, thread: Option<&Thread>) -> SendButton {
    if has_text {
        SendButton::Send
    } else if thread.is_some_and(Thread::is_busy) {
        SendButton::Stop
    } else {
        SendButton::Disabled
    }
}

pub(super) fn note_line(
    text: SharedString,
    id: &'static str,
    label: &'static str,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    crate::frost::capsule_glass(
        10.,
        banner_row()
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(
                banner_button(id, label)
                    .debug_selector(move || id.to_owned())
                    .on_click(move |_, window, cx| on_press(window, cx)),
            ),
    )
}

fn edit_banner(id: ThreadId, cx: &Context<Shell>) -> AnyElement {
    crate::frost::capsule_glass(
        10.,
        banner_row()
            .child(Icon::PEN.render(13., theme::text_muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child("Sends as a new message. The earlier one stays."),
            )
            .child(
                banner_button("cancel-edit", "Cancel")
                    .debug_selector(|| "cancel-edit".to_owned())
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.end_edit(id, window, cx);
                        cx.notify();
                    })),
            ),
    )
    .into_any_element()
}

fn queued_banner(id: ThreadId, queued: &[QueuedMessage], cx: &Context<Shell>) -> AnyElement {
    let rows = queued.iter().enumerate().map(|(index, (text, _))| {
        crate::frost::capsule_glass(
            10.,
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
                        .debug_selector(|| "send-now".to_owned())
                        .on_click(
                            cx.listener(move |shell, _, _, cx| {
                                shell.send_queued_now(id, index, cx)
                            }),
                        ),
                )
                .child(
                    banner_button(("unqueue", index), "")
                        .child(Icon::X.render(11., theme::text_muted()))
                        .on_click(
                            cx.listener(move |shell, _, _, cx| shell.drop_queued(id, index, cx)),
                        ),
                ),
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
        |shell, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => shell.send(window, cx),
            InputEvent::Change => {
                shell.dictation.edited(input);
                shell.look_for_mention(input, cx);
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
    if !thread.can_start_turn() {
        thread.reply_mode.enqueue((text, files));
        return false;
    }
    thread.when = "now";
    thread.start_plan_outside_plan_mode();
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
        Runner::Missing(trouble) => {
            turn.live.not_sent(trouble);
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
