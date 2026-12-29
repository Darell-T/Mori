use std::borrow::Cow;

use gpui::{App, AssetSource, Img, Result, Rgba, SharedString, Styled, Svg, img, px, svg};

use crate::file_icon::FileIcon;

const FONTS: [&[u8]; 5] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/IoskeleyMonoTerm-Regular.ttf"),
    include_bytes!("../assets/fonts/IoskeleyMonoTerm-Medium.ttf"),
];

pub(crate) fn load_fonts(cx: &App) {
    let fonts = FONTS.map(Cow::Borrowed).to_vec();
    cx.text_system()
        .add_fonts(fonts)
        .expect("the bundled fonts are valid font files");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Icon {
    path: &'static str,
    bytes: &'static [u8],
}

impl Icon {
    pub(crate) const ARROW_UP: Self = Self {
        path: "icons/arrow-up.svg",
        bytes: include_bytes!("../assets/icons/arrow-up.svg"),
    };
    pub(crate) const BRANCH: Self = Self {
        path: "icons/branch.svg",
        bytes: include_bytes!("../assets/icons/branch.svg"),
    };
    pub(crate) const CALENDAR: Self = Self {
        path: "icons/calendar.svg",
        bytes: include_bytes!("../assets/icons/calendar.svg"),
    };
    pub(crate) const CARD_EDGE: Self = Self {
        path: "icons/card-edge.svg",
        bytes: include_bytes!("../assets/icons/card-edge.svg"),
    };
    pub(crate) const CARD_FACE: Self = Self {
        path: "icons/card-face.svg",
        bytes: include_bytes!("../assets/icons/card-face.svg"),
    };
    pub(crate) const CHEVRON_DOWN: Self = Self {
        path: "icons/chevron-down.svg",
        bytes: include_bytes!("../assets/icons/chevron-down.svg"),
    };
    pub(crate) const CHEVRON_LEFT: Self = Self {
        path: "icons/chevron-left.svg",
        bytes: include_bytes!("../assets/icons/chevron-left.svg"),
    };
    pub(crate) const CHEVRON_RIGHT: Self = Self {
        path: "icons/chevron-right.svg",
        bytes: include_bytes!("../assets/icons/chevron-right.svg"),
    };
    pub(crate) const CLOCK: Self = Self {
        path: "icons/clock.svg",
        bytes: include_bytes!("../assets/icons/clock.svg"),
    };
    pub(crate) const FILE: Self = Self {
        path: "icons/file.svg",
        bytes: include_bytes!("../assets/icons/file.svg"),
    };
    pub(crate) const FOLDER: Self = Self {
        path: "icons/folder.svg",
        bytes: include_bytes!("../assets/icons/folder.svg"),
    };
    pub(crate) const GAUGE: Self = Self {
        path: "icons/gauge.svg",
        bytes: include_bytes!("../assets/icons/gauge.svg"),
    };
    pub(crate) const LAPTOP: Self = Self {
        path: "icons/laptop.svg",
        bytes: include_bytes!("../assets/icons/laptop.svg"),
    };
    pub(crate) const LOCK: Self = Self {
        path: "icons/lock.svg",
        bytes: include_bytes!("../assets/icons/lock.svg"),
    };
    pub(crate) const SHIELD_OFF: Self = Self {
        path: "icons/shield-off.svg",
        bytes: include_bytes!("../assets/icons/shield-off.svg"),
    };
    pub(crate) const THOUGHT: Self = Self {
        path: "icons/thought.svg",
        bytes: include_bytes!("../assets/icons/thought.svg"),
    };
    pub(crate) const MIC: Self = Self {
        path: "icons/mic.svg",
        bytes: include_bytes!("../assets/icons/mic.svg"),
    };
    pub(crate) const PANEL_LEFT: Self = Self {
        path: "icons/panel-left.svg",
        bytes: include_bytes!("../assets/icons/panel-left.svg"),
    };
    pub(crate) const DETAILS: Self = Self {
        path: "icons/details.svg",
        bytes: include_bytes!("../assets/icons/details.svg"),
    };
    pub(crate) const PEN: Self = Self {
        path: "icons/pen.svg",
        bytes: include_bytes!("../assets/icons/pen.svg"),
    };
    pub(crate) const PULL_REQUEST: Self = Self {
        path: "icons/pull-request.svg",
        bytes: include_bytes!("../assets/icons/pull-request.svg"),
    };
    pub(crate) const SEARCH: Self = Self {
        path: "icons/search.svg",
        bytes: include_bytes!("../assets/icons/search.svg"),
    };
    pub(crate) const SETTINGS: Self = Self {
        path: "icons/settings.svg",
        bytes: include_bytes!("../assets/icons/settings.svg"),
    };
    pub(crate) const PLUS: Self = Self {
        path: "icons/plus.svg",
        bytes: include_bytes!("../assets/icons/plus.svg"),
    };
    pub(crate) const TERMINAL: Self = Self {
        path: "icons/terminal.svg",
        bytes: include_bytes!("../assets/icons/terminal.svg"),
    };
    pub(crate) const X: Self = Self {
        path: "icons/x.svg",
        bytes: include_bytes!("../assets/icons/x.svg"),
    };
    pub(crate) const USERS: Self = Self {
        path: "icons/users.svg",
        bytes: include_bytes!("../assets/icons/users.svg"),
    };

    pub(crate) const CHECK: Self = Self {
        path: "icons/check.svg",
        bytes: include_bytes!("../assets/icons/check.svg"),
    };
    pub(crate) const STOP: Self = Self {
        path: "icons/stop.svg",
        bytes: include_bytes!("../assets/icons/stop.svg"),
    };
    pub(crate) const COPY: Self = Self {
        path: "icons/copy.svg",
        bytes: include_bytes!("../assets/icons/copy.svg"),
    };
    pub(crate) const RETRY: Self = Self {
        path: "icons/retry.svg",
        bytes: include_bytes!("../assets/icons/retry.svg"),
    };
    pub(crate) const MORE: Self = Self {
        path: "icons/more.svg",
        bytes: include_bytes!("../assets/icons/more.svg"),
    };
    pub(crate) const PIN: Self = Self {
        path: "icons/pin.svg",
        bytes: include_bytes!("../assets/icons/pin.svg"),
    };
    pub(crate) const TRASH: Self = Self {
        path: "icons/trash.svg",
        bytes: include_bytes!("../assets/icons/trash.svg"),
    };
    pub(crate) const SHIELD: Self = Self {
        path: "icons/shield.svg",
        bytes: include_bytes!("../assets/icons/shield.svg"),
    };
    pub(crate) const SHIELD_CHECK: Self = Self {
        path: "icons/shield-check.svg",
        bytes: include_bytes!("../assets/icons/shield-check.svg"),
    };
    pub(crate) const HAND: Self = Self {
        path: "icons/hand.svg",
        bytes: include_bytes!("../assets/icons/hand.svg"),
    };
    pub(crate) const ARROW_DOWN: Self = Self {
        path: "icons/arrow-down.svg",
        bytes: include_bytes!("../assets/icons/arrow-down.svg"),
    };
    pub(crate) const CORNER: Self = Self {
        path: "icons/corner.svg",
        bytes: include_bytes!("../assets/icons/corner.svg"),
    };
    pub(crate) const IMAGE: Self = Self {
        path: "icons/image.svg",
        bytes: include_bytes!("../assets/icons/image.svg"),
    };
    pub(crate) const MAXIMIZE: Self = Self {
        path: "icons/maximize.svg",
        bytes: include_bytes!("../assets/icons/maximize.svg"),
    };
    pub(crate) const MINIMIZE: Self = Self {
        path: "icons/minimize.svg",
        bytes: include_bytes!("../assets/icons/minimize.svg"),
    };
    pub(crate) const STAR: Self = Self {
        path: "icons/star.svg",
        bytes: include_bytes!("../assets/icons/star.svg"),
    };
    pub(crate) const STAR_FILLED: Self = Self {
        path: "icons/star-filled.svg",
        bytes: include_bytes!("../assets/icons/star-filled.svg"),
    };
    pub(crate) const PLAN: Self = Self {
        path: "icons/plan.svg",
        bytes: include_bytes!("../assets/icons/plan.svg"),
    };

    pub(crate) const PR_OPEN: Self = Self {
        path: "icons/octicons/git-pull-request.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-pull-request.svg"),
    };
    pub(crate) const PR_MERGED: Self = Self {
        path: "icons/octicons/git-merge.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-merge.svg"),
    };
    pub(crate) const PR_CLOSED: Self = Self {
        path: "icons/octicons/git-pull-request-closed.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-pull-request-closed.svg"),
    };
    pub(crate) const PR_DRAFT: Self = Self {
        path: "icons/octicons/git-pull-request-draft.svg",
        bytes: include_bytes!("../assets/icons/octicons/git-pull-request-draft.svg"),
    };
    pub(crate) const CHECK_PASSED: Self = Self {
        path: "icons/octicons/check-circle-fill.svg",
        bytes: include_bytes!("../assets/icons/octicons/check-circle-fill.svg"),
    };
    pub(crate) const CHECK_FAILED: Self = Self {
        path: "icons/octicons/x-circle-fill.svg",
        bytes: include_bytes!("../assets/icons/octicons/x-circle-fill.svg"),
    };
    pub(crate) const CHECK_RUNNING: Self = Self {
        path: "icons/octicons/dot-fill.svg",
        bytes: include_bytes!("../assets/icons/octicons/dot-fill.svg"),
    };

    pub(crate) const CLAUDE: Self = Self {
        path: "icons/providers/claude.svg",
        bytes: include_bytes!("../assets/icons/providers/claude.svg"),
    };
    pub(crate) const CURSOR: Self = Self {
        path: "icons/providers/cursor.svg",
        bytes: include_bytes!("../assets/icons/providers/cursor.svg"),
    };
    pub(crate) const DEEPSEEK: Self = Self {
        path: "icons/providers/deepseek.svg",
        bytes: include_bytes!("../assets/icons/providers/deepseek.svg"),
    };
    pub(crate) const MODEL: Self = Self {
        path: "icons/providers/model.svg",
        bytes: include_bytes!("../assets/icons/providers/model.svg"),
    };
    pub(crate) const GROK: Self = Self {
        path: "icons/providers/grok.svg",
        bytes: include_bytes!("../assets/icons/providers/grok.svg"),
    };
    pub(crate) const VSCODE: Self = Self {
        path: "icons/editors/vscode.svg",
        bytes: include_bytes!("../assets/icons/editors/vscode.svg"),
    };
    pub(crate) const ZED: Self = Self {
        path: "icons/editors/zed.svg",
        bytes: include_bytes!("../assets/icons/editors/zed.svg"),
    };
    pub(crate) const WINDSURF: Self = Self {
        path: "icons/editors/windsurf.svg",
        bytes: include_bytes!("../assets/icons/editors/windsurf.svg"),
    };
    pub(crate) const OPENAI: Self = Self {
        path: "icons/providers/openai.svg",
        bytes: include_bytes!("../assets/icons/providers/openai.svg"),
    };

    pub(crate) const DIFF: Self = Self {
        path: "icons/diff.svg",
        bytes: include_bytes!("../assets/icons/diff.svg"),
    };
    pub(crate) const SPLIT: Self = Self {
        path: "icons/split.svg",
        bytes: include_bytes!("../assets/icons/split.svg"),
    };
    pub(crate) const EYE: Self = Self {
        path: "icons/eye.svg",
        bytes: include_bytes!("../assets/icons/eye.svg"),
    };
    pub(crate) const PLAY: Self = Self {
        path: "icons/play.svg",
        bytes: include_bytes!("../assets/icons/play.svg"),
    };
    pub(crate) const SPINNER: Self = Self {
        path: "icons/spinner.svg",
        bytes: include_bytes!("../assets/icons/spinner.svg"),
    };
    pub(crate) const ALERT: Self = Self {
        path: "icons/alert.svg",
        bytes: include_bytes!("../assets/icons/alert.svg"),
    };
    pub(crate) const QUESTION: Self = Self {
        path: "icons/question.svg",
        bytes: include_bytes!("../assets/icons/question.svg"),
    };
    pub(crate) const AUTO_COMPACT: Self = Self {
        path: "icons/auto-compact.svg",
        bytes: include_bytes!("../assets/icons/auto-compact.svg"),
    };
    pub(crate) const COMPOSER_FOLDER: Self = Self {
        path: "icons/composer-folder.svg",
        bytes: include_bytes!("../assets/icons/composer-folder.svg"),
    };
    pub(crate) const MORI_MARK: Self = Self {
        path: "icons/mori-mark.svg",
        bytes: include_bytes!("../assets/icons/mori-mark.svg"),
    };

    const ALL: [Self; 69] = [
        Self::DIFF,
        Self::SPLIT,
        Self::EYE,
        Self::PLAY,
        Self::ALERT,
        Self::QUESTION,
        Self::ARROW_UP,
        Self::BRANCH,
        Self::CALENDAR,
        Self::CLOCK,
        Self::GAUGE,
        Self::LAPTOP,
        Self::CHEVRON_DOWN,
        Self::CHEVRON_LEFT,
        Self::CHEVRON_RIGHT,
        Self::FILE,
        Self::FOLDER,
        Self::LOCK,
        Self::SHIELD_OFF,
        Self::MIC,
        Self::THOUGHT,
        Self::PANEL_LEFT,
        Self::DETAILS,
        Self::PEN,
        Self::PULL_REQUEST,
        Self::SEARCH,
        Self::SETTINGS,
        Self::PLUS,
        Self::TERMINAL,
        Self::USERS,
        Self::X,
        Self::CHECK,
        Self::STOP,
        Self::COPY,
        Self::RETRY,
        Self::MORE,
        Self::PIN,
        Self::TRASH,
        Self::SHIELD,
        Self::SHIELD_CHECK,
        Self::HAND,
        Self::ARROW_DOWN,
        Self::CORNER,
        Self::IMAGE,
        Self::MAXIMIZE,
        Self::MINIMIZE,
        Self::STAR,
        Self::STAR_FILLED,
        Self::PLAN,
        Self::CLAUDE,
        Self::CURSOR,
        Self::DEEPSEEK,
        Self::MODEL,
        Self::GROK,
        Self::OPENAI,
        Self::VSCODE,
        Self::ZED,
        Self::WINDSURF,
        Self::PR_OPEN,
        Self::PR_MERGED,
        Self::PR_CLOSED,
        Self::PR_DRAFT,
        Self::CHECK_PASSED,
        Self::CHECK_FAILED,
        Self::CHECK_RUNNING,
        Self::AUTO_COMPACT,
        Self::COMPOSER_FOLDER,
        Self::MORI_MARK,
        Self::SPINNER,
    ];

    pub(crate) fn render(self, size: f32, color: Rgba) -> Svg {
        self.render_sized(size, size, color)
    }

    pub(crate) fn render_sized(self, width: f32, height: f32, color: Rgba) -> Svg {
        svg()
            .path(self.path)
            .w(px(width))
            .h(px(height))
            .flex_none()
            .text_color(color)
    }
}

const ANTIGRAVITY_LOGO: (&str, &[u8]) = (
    "icons/providers/antigravity-color.svg",
    include_bytes!("../assets/icons/providers/antigravity-color.svg"),
);

pub(crate) fn antigravity_logo(size: f32) -> Img {
    img(ANTIGRAVITY_LOGO.0).size(px(size)).flex_none()
}

const GEMINI_LOGO: (&str, &[u8]) = (
    "icons/providers/gemini-color.svg",
    include_bytes!("../assets/icons/providers/gemini-color.svg"),
);

pub(crate) fn gemini_logo(size: f32) -> Img {
    img(GEMINI_LOGO.0).size(px(size)).flex_none()
}

pub(crate) struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let icons = Icon::ALL.into_iter().map(|icon| (icon.path, icon.bytes));
        let files = FileIcon::ALL
            .into_iter()
            .map(|icon| (icon.path, icon.bytes));
        Ok(icons
            .chain(files)
            .chain([ANTIGRAVITY_LOGO, GEMINI_LOGO])
            .find(|&(each, _)| each == path)
            .map(|(_, bytes)| Cow::Borrowed(bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .into_iter()
            .map(|icon| icon.path)
            .chain(FileIcon::ALL.into_iter().map(|icon| icon.path))
            .filter(|icon| icon.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads_by_its_own_path() {
        for icon in Icon::ALL {
            let bytes = Assets.load(icon.path).unwrap().expect("icon is served");
            assert!(bytes.starts_with(b"<svg"), "{icon:?} is not an SVG");
        }
        for icon in FileIcon::ALL {
            let bytes = Assets
                .load(icon.path)
                .unwrap()
                .expect("file icon is served");
            assert!(bytes.starts_with(b"<svg"), "{icon:?} is not an SVG");
        }
        assert!(Assets.load("icons/missing.svg").unwrap().is_none());
    }

    #[test]
    fn the_antigravity_logo_loads_in_color() {
        let bytes = Assets
            .load(ANTIGRAVITY_LOGO.0)
            .unwrap()
            .expect("it is served");
        let logo = std::str::from_utf8(&bytes).unwrap();
        assert!(logo.contains("radialGradient") && !logo.contains("currentColor"));
    }
}
