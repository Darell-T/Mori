use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Div, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::{
    agent::{Act, ICON_COLUMN, ICON_GAP, ICON_SIDE, in_two_units, lines_changed, status_row},
    assets::Icon,
    helpers::{Talk, TalkKind, first_line},
    markdown::{self, Scope},
    text_size::scaled,
    theme, thread_view,
    ui::Fold,
};

pub(crate) fn talk_line(
    talk: &Talk,
    fold: Fold,
    (entry, shown, step): (usize, usize, usize),
    scope: &Scope,
) -> AnyElement {
    if talk.kind.is_a_bubble() {
        return thread_view::heard(talk, (entry, shown), scope).into_any_element();
    }
    let act = scope.act.clone();
    let color = if is_from_the_helper(talk.kind) {
        theme::text()
    } else {
        theme::text_muted()
    };
    let words = first_line(&talk.text);
    let is_named_after_its_task =
        talk.kind == TalkKind::Asked && words.starts_with(talk.name.as_ref());
    let icon = match talk.kind {
        TalkKind::Finished => Icon::CHECK
            .render(ICON_SIDE, theme::green())
            .into_any_element(),
        _ => talk.icon().logo(ICON_SIDE),
    };
    let line = status_row(icon)
        .id((SharedString::from(format!("talk-{entry}")), step))
        .debug_selector(|| format!("talk-{entry}-{step}"))
        .tab_index(0)
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(color)
        .hover(|style| style.text_color(theme::text()))
        .on_click(move |_, window, cx| act(entry, Act::Toggle(step), window, cx))
        .child(who(talk))
        .children(receipt(talk, entry, step))
        .when(fold == Fold::Folded && !is_named_after_its_task, |line| {
            line.child(
                div()
                    .debug_selector(|| format!("talk-words-{entry}-{step}"))
                    .min_w_0()
                    .truncate()
                    .child(words),
            )
        });
    div()
        .flex()
        .flex_col()
        .child(line)
        .when(fold == Fold::Open, |shown_line| {
            shown_line.child(whole_message(talk, (entry, shown, step), scope))
        })
        .into_any_element()
}

fn is_from_the_helper(kind: TalkKind) -> bool {
    match kind {
        TalkKind::Replied | TalkKind::Wondered | TalkKind::Finished | TalkKind::Failed => true,
        TalkKind::Asked | TalkKind::Told | TalkKind::Heard | TalkKind::Advised(_) => false,
    }
}

fn who(talk: &Talk) -> Div {
    let name_color = if is_from_the_helper(talk.kind) {
        theme::text()
    } else {
        theme::text_soft()
    };
    let name = div()
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::MEDIUM)
        .text_color(name_color)
        .child(talk.name.clone());
    let word = |word: &'static str| div().flex_none().child(word);
    let muted = |said: &'static str| word(said).text_color(theme::text_muted());
    let who = div()
        .flex_shrink_0()
        .max_w(gpui::relative(0.6))
        .flex()
        .gap(px(4.));
    match talk.kind {
        TalkKind::Asked => who.child(word("Asked")).child(name),
        TalkKind::Told => who.child(word("Told")).child(name),
        TalkKind::Replied => who.child(name).child(muted("replied")),
        TalkKind::Wondered => who.child(name).child(muted("has a question")),
        TalkKind::Finished => who
            .child(name.font_weight(FontWeight::SEMIBOLD))
            .child(word("finished").text_color(theme::green())),
        TalkKind::Failed => who
            .child(name)
            .child(word("failed").text_color(theme::coral())),
        TalkKind::Heard | TalkKind::Advised(_) => who.child(name),
    }
}

fn receipt(talk: &Talk, entry: usize, step: usize) -> Option<Div> {
    let lines = lines_changed(talk.receipt.edited).map(|lines| lines.font_family(theme::UI_FONT));
    let took = talk
        .receipt
        .took
        .map(|took| div().child(in_two_units(took.as_secs().max(1))));
    let facts: Vec<Div> = [lines, took].into_iter().flatten().collect();
    (!facts.is_empty()).then(|| {
        div()
            .debug_selector(|| format!("talk-receipt-{entry}-{step}"))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .text_color(theme::text_muted())
            .children(facts.into_iter().flat_map(|fact| [div().child("·"), fact]))
    })
}

fn whole_message(talk: &Talk, (entry, shown, step): (usize, usize, usize), scope: &Scope) -> Div {
    let act = scope.act.clone();
    let helper = talk.helper.clone();
    let open = div()
        .id((SharedString::from(format!("open-helper-{entry}")), step))
        .debug_selector(|| format!("open-helper-{entry}-{step}"))
        .tab_index(0)
        .self_start()
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .text_size(px(scaled(13.)))
        .text_color(theme::text_muted())
        .cursor_pointer()
        .hover(|style| style.text_color(theme::text()))
        .on_click(move |_, window, cx| {
            act(entry, Act::OpenHelper(helper.clone()), window, cx);
        })
        .child(SharedString::from(format!("Open {}", talk.name)))
        .child(Icon::CHEVRON_RIGHT.render(11., theme::text_muted()));
    div()
        .debug_selector(|| format!("talk-whole-{entry}-{step}"))
        .pl(px(ICON_COLUMN + ICON_GAP))
        .pt(px(2.))
        .pb(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .text_color(theme::text_soft())
        .when(!talk.text.is_empty(), |whole| {
            whole.child(markdown::render(&talk.text, (entry, shown), scope))
        })
        .child(open)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kratos_protocol::HelperId;

    use super::*;
    use crate::{helpers::Receipt, live::Lines, provider::Provider};

    fn has_receipt(edited: Lines, took: Option<Duration>) -> bool {
        let talk = Talk {
            helper: HelperId::new("h".into()),
            name: "Scout".into(),
            agent: Provider::Claude,
            model: None,
            kind: TalkKind::Finished,
            text: "There are 6.".into(),
            receipt: Receipt { edited, took },
        };
        receipt(&talk, 0, 0).is_some()
    }

    #[test]
    fn a_receipt_shows_only_what_is_known() {
        let edited = Lines::Counted {
            added: 2,
            removed: 1,
        };
        assert!(has_receipt(edited, None));
        assert!(has_receipt(Lines::Unknown, Some(Duration::from_secs(45))));
        assert!(!has_receipt(Lines::Unknown, None));
    }
}
