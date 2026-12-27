use gpui::{
    AnimationExt as _, AnyElement, Div, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Transformation,
    div, percentage, px,
};
use kratos_protocol::{CompactedSize, Compaction, ContextUsage};

use crate::{
    agent::Act,
    assets::Icon,
    markdown::{self, Scope},
    motion, theme,
};

const TEXT: f32 = 13.;
const AROUND: f32 = 12.;
const REASON_WIDTH: f32 = 460.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContextSize {
    pub(crate) tokens: i64,
    pub(crate) window: i64,
}

impl ContextSize {
    pub(crate) fn of(usage: &ContextUsage) -> Option<Self> {
        let window = usage.context_window.filter(|window| *window > 0)?;
        Some(Self {
            tokens: usage.total_tokens,
            window,
        })
    }

    pub(crate) fn fraction(self) -> f32 {
        self.tokens as f32 / self.window as f32
    }

    pub(crate) fn after(self, size: CompactedSize) -> Option<Self> {
        match size {
            CompactedSize::BeforeAndAfter { after_tokens, .. } => Some(Self {
                tokens: after_tokens,
                ..self
            }),
            CompactedSize::Unreported | CompactedSize::Before { .. } => None,
        }
    }
}

pub(crate) fn short_tokens(tokens: i64) -> String {
    let at_most = |value: f64, places: usize| {
        let words = format!("{value:.places$}");
        words.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    let thousands = tokens as f64 / 1000.;
    match tokens {
        999_500.. => format!("{}M", at_most(thousands / 1000., 2)),
        9_950.. => format!("{thousands:.0}k"),
        _ => format!("{}k", at_most(thousands, 1)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CompactEnd {
    Compacted(Compaction),
    Failed(SharedString),
}

impl CompactEnd {
    pub(crate) fn headline(&self) -> SharedString {
        match self {
            Self::Failed(_) => "Couldn't compact".into(),
            Self::Compacted(compaction) => match compaction.size {
                CompactedSize::Unreported => "Compacted".into(),
                CompactedSize::Before { before_tokens } => {
                    format!("Compacted from {}", short_tokens(before_tokens)).into()
                }
                CompactedSize::BeforeAndAfter {
                    before_tokens,
                    after_tokens,
                } => format!(
                    "Compacted from {} to {}",
                    short_tokens(before_tokens),
                    short_tokens(after_tokens)
                )
                .into(),
            },
        }
    }

    pub(crate) fn summary(&self) -> Option<&str> {
        match self {
            Self::Compacted(compaction) => compaction
                .summary
                .as_deref()
                .map(str::trim)
                .filter(|summary| !summary.is_empty()),
            Self::Failed(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SummaryFold {
    Folded,
    Open,
}

impl SummaryFold {
    pub(crate) fn of(is_open: bool) -> Self {
        if is_open { Self::Open } else { Self::Folded }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LineAt {
    pub(crate) entry: usize,
    pub(crate) shown: usize,
    pub(crate) step: usize,
}

pub(crate) fn compacted_line(
    end: &CompactEnd,
    fold: SummaryFold,
    at: LineAt,
    scope: &Scope,
) -> AnyElement {
    let rule = || div().flex_1().h(px(1.)).bg(theme::divider());
    let words = match (end, end.summary()) {
        (CompactEnd::Failed(_), _) => headline(end).text_color(theme::coral()).into_any_element(),
        (CompactEnd::Compacted(_), None) => headline(end).into_any_element(),
        (CompactEnd::Compacted(_), Some(_)) => opens_summary(end, fold, at, scope),
    };
    div()
        .debug_selector(|| "compacted".to_owned())
        .py(px(AROUND))
        .flex()
        .flex_col()
        .gap(px(10.))
        .text_size(px(TEXT))
        .text_color(theme::text_soft())
        .child(
            div()
                .min_h(px(26.))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(rule())
                .child(words)
                .child(rule()),
        )
        .children(below(end, fold, at, scope))
        .into_any_element()
}

fn headline(end: &CompactEnd) -> Div {
    div().flex_none().child(end.headline())
}

fn opens_summary(end: &CompactEnd, fold: SummaryFold, at: LineAt, scope: &Scope) -> AnyElement {
    let act = scope.act.clone();
    let to = match fold {
        SummaryFold::Folded => 0.,
        SummaryFold::Open => 0.25,
    };
    let LineAt { entry, step, .. } = at;
    div()
        .id(SharedString::from(format!("compacted-{entry}-{step}")))
        .debug_selector(|| "compacted-summary-button".to_owned())
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.text_color(theme::text()))
        .on_click(move |_, window, cx| act(entry, Act::Toggle(step), window, cx))
        .child(headline(end))
        .child(
            Icon::CHEVRON_RIGHT
                .render(12., theme::text_muted())
                .with_animation(
                    SharedString::from(format!("compacted-turn-{entry}-{step}-{to}")),
                    motion::appear(motion::QUICK_DURATION),
                    move |chevron, turned| {
                        chevron.with_transformation(Transformation::rotate(percentage(to * turned)))
                    },
                ),
        )
        .into_any_element()
}

fn below(end: &CompactEnd, fold: SummaryFold, at: LineAt, scope: &Scope) -> Option<Div> {
    if let CompactEnd::Failed(reason) = end {
        return Some(
            div().flex().justify_center().child(
                div()
                    .debug_selector(|| "compacted-reason".to_owned())
                    .max_w(px(REASON_WIDTH))
                    .text_color(theme::text_muted())
                    .text_center()
                    .child(reason.clone()),
            ),
        );
    }
    let summary = end.summary().filter(|_| fold == SummaryFold::Open)?;
    Some(
        div()
            .debug_selector(|| "compacted-summary".to_owned())
            .px(px(14.))
            .py(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme::divider())
            .child(markdown::render(summary, (at.entry, at.shown), scope)),
    )
}

#[cfg(test)]
mod tests {
    use kratos_protocol::CompactStart;

    use super::*;

    #[test]
    fn token_counts_are_short() {
        for (tokens, said) in [
            (640, "0.6k"),
            (5_200, "5.2k"),
            (9_960, "10k"),
            (54_000, "54k"),
            (212_400, "212k"),
            (999_600, "1M"),
            (1_050_000, "1.05M"),
        ] {
            assert_eq!(short_tokens(tokens), said);
        }
    }

    #[test]
    fn the_line_says_only_the_sizes_that_were_reported() {
        let said = |before, after| {
            CompactEnd::Compacted(Compaction {
                started: CompactStart::Automatic,
                size: CompactedSize::of(before, after),
                summary: None,
            })
            .headline()
        };
        assert_eq!(
            said(Some(212_000), Some(54_000)),
            "Compacted from 212k to 54k"
        );
        assert_eq!(said(Some(212_000), None), "Compacted from 212k");
        assert_eq!(said(None, None), "Compacted");
    }
}
