use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, RenderOnce, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, div, img, px,
};
use percent_encoding::percent_decode_str;

use super::{
    Fence, Page, code_body, code_button, code_card, code_title, copy_button, is_drag, lines_of,
    selectable,
};
use crate::{
    agent::Act,
    assets::Icon,
    attached,
    picture::{InReply, Seen, Source, Written, opens_bigger},
    selection::TextId,
    theme::{self, Colors},
    ui::hint,
    viewer::Pictures,
};

pub(super) const PICTURE_HEIGHT: f32 = 360.;
pub(super) const SVG_HEIGHT: f32 = 320.;
const RADIUS: f32 = 10.;
const BORDER: f32 = 1.;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Picture {
    Web(SharedString),
    DataUri(Written),
    File(SharedString),
    TooLarge,
}

impl Picture {
    pub(super) fn of(address: &str) -> Self {
        if ["https://", "http://"]
            .iter()
            .any(|scheme| after_scheme(address, scheme).is_some())
        {
            Self::Web(address.to_owned().into())
        } else if after_scheme(address, "data:").is_some() {
            Written::new(address).map_or(Self::TooLarge, Self::DataUri)
        } else {
            Self::File(address.to_owned().into())
        }
    }

    pub(super) fn name(&self) -> SharedString {
        match self {
            Self::Web(address) | Self::File(address) => {
                let path = address.split(['?', '#']).next().unwrap_or(address);
                attached::label(path.trim_end_matches('/'))
            }
            Self::DataUri(_) | Self::TooLarge => "Picture".into(),
        }
    }
}

fn after_scheme<'a>(address: &'a str, scheme: &str) -> Option<&'a str> {
    let (start, rest) = address.split_at_checked(scheme.len())?;
    start.eq_ignore_ascii_case(scheme).then_some(rest)
}

fn on_disk(address: &str, folder: &Path) -> Option<PathBuf> {
    let path = after_scheme(address, "file://").unwrap_or(address);
    let path = percent_decode_str(path).decode_utf8().ok()?;
    let is_slash = |letter: char| matches!(letter, '/' | '\\');
    let path = path
        .strip_prefix('/')
        .filter(|rest| rest.chars().nth(1) == Some(':'))
        .unwrap_or(&path);
    let is_on_another_computer = path.chars().take(2).filter(|c| is_slash(*c)).count() == 2;
    if path.is_empty() || is_on_another_computer {
        return None;
    }
    let is_whole = Path::new(path).is_absolute();
    (is_whole || !folder.as_os_str().is_empty()).then(|| folder.join(path))
}

type Draw = Box<dyn FnOnce(Loaded, &mut Window, &mut App) -> AnyElement>;

enum Loaded {
    Loading,
    Unreadable,
    Ready(Seen),
}

#[derive(IntoElement)]
struct Loading {
    source: Source,
    colors: Colors,
    draw: Draw,
}

impl Loading {
    fn new(
        source: Source,
        draw: impl FnOnce(Loaded, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            source,
            colors: Colors::here(),
            draw: Box::new(draw),
        }
    }
}

impl RenderOnce for Loading {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let loaded = match window.use_asset::<InReply>(&self.source, cx) {
            None => Loaded::Loading,
            Some(None) => Loaded::Unreadable,
            Some(Some(seen)) => Loaded::Ready(seen),
        };
        self.colors.draw(|| (self.draw)(loaded, window, cx))
    }
}

pub(super) fn picture(
    shown: (&SharedString, &Picture),
    at: (TextId, String),
    page: &Page,
) -> AnyElement {
    theme::on_card(|| picture_card(shown, at, page))
}

fn picture_card(
    (alt, src): (&SharedString, &Picture),
    (text_id, id): (TextId, String),
    page: &Page,
) -> AnyElement {
    let scope = page.scope;
    let shown = page.next_picture_shown();
    let id = SharedString::from(id);
    let words = (!alt.is_empty()).then(|| selectable(alt.clone(), text_id, scope));
    let name = src.name();
    let source = match src {
        Picture::Web(address) => return dimmed(web_card(id, address, name, words), shown),
        Picture::TooLarge => None,
        Picture::DataUri(uri) => Some((Source::DataUri(uri.clone()), None)),
        Picture::File(address) => on_disk(address, scope.thread.folder).map(|path| {
            let file = attached::file(&path);
            let bigger = opens_bigger(&file).then(|| Pictures::opened_at(0, &[file]));
            let source = Source::File {
                path,
                reply: page.at,
            };
            (source, bigger)
        }),
    };
    let Some((source, bigger)) = source else {
        return dimmed(unreadable_card(name, words), shown);
    };
    let act = scope.act.clone();
    let card = Loading::new(source, move |loaded, _, _| match loaded {
        Loaded::Loading => div().h(px(PICTURE_HEIGHT)).into_any_element(),
        Loaded::Unreadable => unreadable_card(name, words).into_any_element(),
        Loaded::Ready(seen) => {
            let card = framed(id, &seen).when_some(bigger, |card, pictures| {
                card.tab_index(0)
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        act(0, Act::SeePictures(pictures.clone()), window, cx);
                    })
            });
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.))
                .child(card)
                .children(words.map(|words| {
                    words
                        .debug_selector(|| "picture-words".to_owned())
                        .max_w_full()
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .text_color(theme::text_muted())
                }))
                .into_any_element()
        }
    });
    dimmed(div().child(card), shown)
}

fn dimmed(card: impl IntoElement, shown: f32) -> AnyElement {
    div()
        .when(shown < 1., |card| card.opacity(shown))
        .child(card)
        .into_any_element()
}

fn fitted(seen: &Seen, tallest: f32) -> Div {
    let scale = (tallest / seen.size.height).min(1.);
    let size = seen.size.map(|side| side * scale);
    div()
        .w(px(size.width))
        .max_w_full()
        .aspect_ratio(size.width / size.height)
}

fn framed(id: SharedString, seen: &Seen) -> Stateful<Div> {
    fitted(seen, PICTURE_HEIGHT - BORDER * 2.)
        .id(id)
        .debug_selector(|| "reply-picture".to_owned())
        .rounded(px(RADIUS))
        .border_1()
        .border_color(theme::ink(0.08))
        .when_some(seen.paper.color(), gpui::Styled::bg)
        .child(
            img(seen.image.clone())
                .size_full()
                .rounded(px(RADIUS - BORDER))
                .object_fit(ObjectFit::Contain),
        )
}

fn small_card(name: SharedString, words: Option<Div>, below: SharedString) -> Div {
    div()
        .max_w_full()
        .px(px(12.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::ink(0.03))
        .child(Icon::IMAGE.render(15., theme::text_muted()))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .text_size(px(13.))
                .line_height(px(18.))
                .child(words.unwrap_or_else(|| div().truncate().child(name)))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(below),
                ),
        )
}

fn web_card(
    id: SharedString,
    address: &SharedString,
    name: SharedString,
    words: Option<Div>,
) -> Div {
    let opened = address.clone();
    div().flex().child(
        small_card(name, words, address.clone())
            .id(id)
            .debug_selector(|| "web-picture".to_owned())
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .tooltip(hint(address.clone()))
            .on_click(move |event, _, cx| {
                let is_dragged = matches!(event, ClickEvent::Mouse(mouse)
                    if is_drag(mouse.down.position, mouse.up.position));
                if !is_dragged {
                    cx.open_url(&opened);
                }
            }),
    )
}

fn unreadable_card(name: SharedString, words: Option<Div>) -> Div {
    let has_words = words.is_some();
    let why = "This picture can't be shown";
    let below = if has_words {
        format!("{why}: {name}")
    } else {
        why.to_owned()
    };
    div().flex().child(
        small_card(name, words, below.into()).debug_selector(|| "unreadable-picture".to_owned()),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Preview,
    Code,
}

impl Look {
    fn other(self) -> Self {
        match self {
            Self::Preview => Self::Code,
            Self::Code => Self::Preview,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Preview => "Preview",
            Self::Code => "Code",
        }
    }
}

pub(super) fn drawing(
    shown: (&Fence, &str, &Written),
    at: (TextId, String),
    page: &Page,
) -> AnyElement {
    theme::on_card(|| drawing_card(shown, at, page))
}

fn drawing_card(
    (fence, text, svg): (&Fence, &str, &Written),
    (text_id, id): (TextId, String),
    page: &Page,
) -> AnyElement {
    let (id, scope) = (SharedString::from(id), page.scope);
    let title = code_title(fence, None);
    let copy = copy_button(&id, text, scope);
    let lines = page.doc.code(text_id.block, fence.language, text);
    let fades = page.fades_in(text, &[]);
    let fades: Vec<_> = lines_of(text, &fades).collect();
    let (style, selection) = (scope.style.clone(), scope.selection.cloned());
    let scroll = page.doc.code_scroll(text_id.block);
    let is_sought = scope
        .selection
        .is_some_and(|selection| selection.seeks(text_id));
    let card = Loading::new(Source::Svg(svg.clone()), move |loaded, window, cx| {
        let key = SharedString::from(format!("{id}-look"));
        let kept = window.use_keyed_state(key.clone(), cx, |_, _| Look::Preview);
        let look = if is_sought {
            Look::Code
        } else {
            *kept.read(cx)
        };
        let code = || {
            code_body(
                &lines,
                fades,
                (text_id, &id),
                &style,
                selection.as_ref(),
                scroll.clone(),
            )
        };
        let Loaded::Ready(seen) = loaded else {
            return code_card(title.child(copy), code());
        };
        let turn = code_button(key)
            .debug_selector(|| "svg-look".to_owned())
            .on_click(move |_, _, cx| {
                kept.update(cx, |look, cx| {
                    *look = look.other();
                    cx.notify();
                });
            })
            .child(look.other().name());
        match look {
            Look::Preview => preview(&seen, turn),
            Look::Code => code_card(title.child(turn).child(copy), code()),
        }
    });
    card.into_any_element()
}

fn preview(seen: &Seen, turn: Stateful<Div>) -> AnyElement {
    let toggle = turn
        .px(px(7.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(theme::surface(0.92))
        .border_1()
        .border_color(theme::ink(0.12))
        .opacity(0.)
        .group_hover("inline-svg", |button| button.opacity(1.));
    let frame = fitted(seen, SVG_HEIGHT)
        .relative()
        .group("inline-svg")
        .debug_selector(|| "svg-preview".to_owned())
        .rounded(px(RADIUS))
        .when_some(seen.paper.color(), gpui::Styled::bg)
        .child(
            img(seen.image.clone())
                .size_full()
                .rounded(px(RADIUS))
                .object_fit(ObjectFit::Contain),
        )
        .child(div().absolute().top(px(8.)).right(px(8.)).child(toggle));
    div().flex().items_start().child(frame).into_any_element()
}

#[cfg(test)]
mod tests;
