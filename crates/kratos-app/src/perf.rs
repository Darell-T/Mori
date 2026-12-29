use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Counted {
    RootRender,
    ShellRender,
    TranscriptRender,
    TitleBarRender,
    SidebarRender,
    BackdropRender,
    ScreenRender,
    ComposerRender,
    SessionCardRender,
    ColumnRender,
    OverlayRender,
    LiveLineRender,
    TerminalRender,
    TerminalRead,
    MarkdownParse,
    HighlightedLine,
    MarkdownBlock,
    TurnPart,
    PaintedPath,
    OffscreenMeasure,
    GitSnapshot,
    GitProcess,
    WallpaperProcessed,
    ShimmerShaped,
}

impl Counted {
    const ALL: [Self; 24] = [
        Self::RootRender,
        Self::ShellRender,
        Self::TranscriptRender,
        Self::TitleBarRender,
        Self::SidebarRender,
        Self::BackdropRender,
        Self::ScreenRender,
        Self::ComposerRender,
        Self::SessionCardRender,
        Self::ColumnRender,
        Self::OverlayRender,
        Self::LiveLineRender,
        Self::TerminalRender,
        Self::TerminalRead,
        Self::MarkdownParse,
        Self::HighlightedLine,
        Self::MarkdownBlock,
        Self::TurnPart,
        Self::PaintedPath,
        Self::OffscreenMeasure,
        Self::GitSnapshot,
        Self::GitProcess,
        Self::WallpaperProcessed,
        Self::ShimmerShaped,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts([usize; Counted::ALL.len()]);

impl Counts {
    pub(crate) fn of(&self, counted: Counted) -> usize {
        self.0[counted as usize]
    }

    pub(crate) fn report(&self, scenario: &str) {
        let done: Vec<String> = Counted::ALL
            .into_iter()
            .filter(|counted| self.of(*counted) > 0)
            .map(|counted| format!("{counted:?}={}", self.of(counted)))
            .collect();
        println!("work-count {scenario}: {}", done.join(" "));
    }
}

thread_local! {
    static COUNTS: RefCell<Counts> = RefCell::default();
}

pub(crate) fn count(counted: Counted) {
    COUNTS.with_borrow_mut(|counts| counts.0[counted as usize] += 1);
}

pub(crate) fn work_done_by(act: impl FnOnce()) -> Counts {
    COUNTS.take();
    act();
    COUNTS.take()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_before_an_act_is_not_counted_as_its_own() {
        count(Counted::ShellRender);
        let counts = work_done_by(|| {
            count(Counted::MarkdownParse);
            count(Counted::MarkdownParse);
        });
        assert_eq!(counts.of(Counted::ShellRender), 0);
        assert_eq!(counts.of(Counted::MarkdownParse), 2);
        assert_eq!(work_done_by(|| {}), Counts::default());
    }
}
