use chrono::Local;
use gpui::{AppContext as _, Context, Window};
use kratos_api_client::ClientError;
use kratos_protocol::{AdvisorSettings, ChatAdvisor};

use super::Shell;
use crate::{
    advisor::{AdvisorDisplay, ChatAdvisorDisplay, Switch, Switched, Work, advisor_display},
    advisor_settings::AdvisorChange,
    engine::Engine,
    kept::Kept,
    mention,
    threads::{Thread, ThreadId},
};

impl Shell {
    pub(super) fn show_advisor_settings(&mut self, read: Result<AdvisorSettings, ClientError>) {
        let advisor = &mut self.settings.advisor.kept;
        match read {
            Ok(settings) => *advisor = Kept::Read(settings),
            Err(error) => advisor
                .fail(format!("The advisor's settings weren't saved or read: {error}").into()),
        }
    }

    pub(super) fn handle_advisor_change(&mut self, change: AdvisorChange, cx: &mut Context<Self>) {
        if change == AdvisorChange::OpenOrClose {
            self.settings.advisor.open_or_close();
            return;
        }
        let (Some(engine), Some(wanted)) = (
            self.engine.connected().cloned(),
            self.settings.advisor.wanted(change),
        ) else {
            return;
        };
        let saved = cx.background_spawn(async move { engine.set_advisor_settings(&wanted) });
        cx.spawn(async move |shell, cx| {
            let saved = saved.await;
            shell
                .update(cx, |shell, cx| {
                    shell.show_advisor_settings(saved);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn advisor_display_for(&self, thread: &Thread) -> Option<AdvisorDisplay> {
        let work = if thread.is_busy() {
            Work::Running
        } else {
            Work::Over
        };
        let looks = self.settings.advisor.looks();
        advisor_display(&thread.advisor.status, looks, work, &Local::now())
    }

    pub(super) fn advisor_on_the_line(&self, thread: &Thread) -> Option<ChatAdvisorDisplay> {
        let display = self
            .advisor_display_for(thread)
            .filter(|_| !thread.kind.is_helper())?;
        Some(ChatAdvisorDisplay {
            chat: thread.id,
            display,
        })
    }

    pub(super) fn ask_about_advisor(&self, chat: ThreadId, cx: &mut Context<Self>) {
        self.with_advisor_of(
            chat,
            cx,
            |engine, remote| engine.chat_advisor(remote),
            |thread, read| {
                if let Ok(advisor) = read {
                    thread.advisor.read(advisor);
                }
            },
        );
    }

    pub(super) fn switch_advisor(&self, chat: ThreadId, to: Switch, cx: &mut Context<Self>) {
        self.with_advisor_of(
            chat,
            cx,
            move |engine, remote| engine.set_chat_advisor(remote, to == Switch::On),
            move |thread, saved| {
                thread.advisor.switched = match saved {
                    Ok(advisor) => {
                        thread.advisor.read(advisor);
                        Switched::To(to)
                    }
                    Err(_) => Switched::Failed,
                };
            },
        );
    }

    fn with_advisor_of(
        &self,
        chat: ThreadId,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&Engine, &kratos_protocol::ThreadId) -> Result<ChatAdvisor, ClientError>
        + Send
        + 'static,
        then: impl FnOnce(&mut Thread, Result<ChatAdvisor, ClientError>) + 'static,
    ) {
        let (Some(engine), Some(remote)) = (self.engine.connected().cloned(), self.remote_of(chat))
        else {
            return;
        };
        let answer = cx.background_spawn(async move { ask(&engine, &remote) });
        cx.spawn(async move |shell, cx| {
            let answer = answer.await;
            shell
                .update(cx, |shell, cx| {
                    if let Some(thread) = shell.thread_mut(chat) {
                        then(thread, answer);
                    }
                    shell.refill_mentions();
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn switch_advisor_from_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = self.reply.read(cx).value();
        let is_command = text.trim().strip_prefix('/') == Some(mention::ADVISOR);
        let Some((chat, to)) = self
            .current()
            .filter(|_| is_command && self.can_ask_aside())
            .map(|thread| (thread.id, thread.advisor.other()))
        else {
            return false;
        };
        self.reply.update(cx, |reply, cx| reply.clean(window, cx));
        self.keep_draft(cx);
        self.switch_advisor(chat, to, cx);
        cx.notify();
        true
    }
}
