use gpui::{AppContext as _, Context, Entity, SharedString, Window};
use gpui_base::input::{InputEvent, TextareaState};

use super::GitTab;
use crate::ui;

pub(super) struct UnfinishedComment {
    pub(super) text: Entity<TextareaState>,
    from: u32,
    to: u32,
}

#[derive(Default)]
pub(super) struct UnfinishedComments {
    open: Option<UnfinishedComment>,
    set_aside: Vec<UnfinishedComment>,
}

impl UnfinishedComment {
    fn new(line: u32, window: &mut Window, cx: &mut Context<GitTab>) -> Self {
        let text = cx.new(|cx| ui::textarea((2, 2), "Tell the agent what to change", window, cx));
        cx.subscribe_in(&text, window, |tab, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                tab.add_comment(cx);
            }
        })
        .detach();
        Self {
            text,
            from: line,
            to: line,
        }
    }

    pub(super) fn lines(&self) -> (u32, u32) {
        (self.from.min(self.to), self.from.max(self.to))
    }

    fn starts_at(&self, line: u32) -> bool {
        self.lines().0 == line
    }

    pub(super) fn words(&self, cx: &Context<GitTab>) -> Option<SharedString> {
        let words = self.text.read(cx).value().trim().to_owned();
        (!words.is_empty()).then(|| words.into())
    }
}

impl UnfinishedComments {
    pub(super) fn open(&self) -> Option<&UnfinishedComment> {
        self.open.as_ref()
    }

    pub(super) fn take_open(&mut self) -> Option<UnfinishedComment> {
        self.open.take()
    }

    pub(super) fn pick(&mut self, line: u32, window: &mut Window, cx: &mut Context<GitTab>) {
        let closes = self.closes_on_click(line);
        self.put_open_aside(cx);
        if !closes {
            let kept = self.take_kept_at(line);
            self.open = Some(kept.unwrap_or_else(|| UnfinishedComment::new(line, window, cx)));
        }
    }

    fn closes_on_click(&self, line: u32) -> bool {
        self.open.as_ref().is_some_and(|open| open.starts_at(line))
    }

    fn take_kept_at(&mut self, line: u32) -> Option<UnfinishedComment> {
        let mut kept = self.set_aside.iter();
        let only_this_line = kept.position(|kept| kept.lines() == (line, line));
        let starts_here = || self.set_aside.iter().position(|kept| kept.starts_at(line));
        let at = only_this_line.or_else(starts_here)?;
        Some(self.set_aside.remove(at))
    }

    pub(super) fn pick_up_to(&mut self, line: u32, window: &mut Window, cx: &mut Context<GitTab>) {
        match &mut self.open {
            Some(open) => open.to = line,
            None => self.pick(line, window, cx),
        }
    }

    pub(super) fn put_open_aside(&mut self, cx: &Context<GitTab>) {
        let written = self.open.take().filter(|open| open.words(cx).is_some());
        self.set_aside.extend(written);
    }

    pub(super) fn is_blank(&self, cx: &Context<GitTab>) -> bool {
        let is_written = |open: &UnfinishedComment| open.words(cx).is_some();
        self.set_aside.is_empty() && !self.open.as_ref().is_some_and(is_written)
    }
}
