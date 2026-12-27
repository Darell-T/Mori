use gpui::{AnyElement, Context, Window};

use super::Shell;
use crate::{
    approval_box::{ApprovalFold, Waiting, approval_box},
    threads::{Place, ThreadId},
};

pub(super) const DENY_HINT: &str = "Or deny it and say what to do instead";

impl Shell {
    pub(super) fn approval_at_composer(
        &self,
        id: ThreadId,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let thread = self.thread(id)?;
        let (entry, approvals) = thread.waiting_approvals()?;
        let approval = *approvals.first()?;
        let fold = if self.folded_approvals.contains(&approval.id) {
            ApprovalFold::Folded
        } else {
            ApprovalFold::Open
        };
        let act = Self::callback2(cx, move |shell, entry, act, window, cx| {
            shell.act_in_thread(id, (entry, act), window, cx);
        });
        let toggle = Self::action(cx, {
            let approval = approval.id.clone();
            move |shell, _, cx| {
                if !shell.folded_approvals.remove(&approval) {
                    shell.folded_approvals.insert(approval.clone());
                }
                cx.notify();
            }
        });
        let waiting = Waiting {
            approval,
            entry,
            count: approvals.len(),
            fold,
        };
        Some(approval_box(
            &waiting,
            &self.scope_of(thread, &act).thread,
            &self.code_style,
            &act,
            toggle,
        ))
    }

    pub(super) fn deny_with_message(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(thread) = self.thread(id) else {
            return false;
        };
        let is_editing = thread.reply_mode.is_editing();
        let Some((entry, _)) = thread.waiting_approvals().filter(|_| !is_editing) else {
            return false;
        };
        let has_files = self.place() == Place::Thread(id) && !self.attached_files().is_empty();
        if has_files || !self.input_of(id).read(cx).value().trim().is_empty() {
            self.deny_with_note(id, entry, window, cx);
        }
        true
    }
}
