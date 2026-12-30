use std::{
    cell::RefCell,
    fs,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use gpui::{Bounds, Context, Modifiers, Pixels, Render, TestAppContext, VisualTestContext};

use super::*;
use crate::{
    agent::OnAct,
    approval_box::ThreadRules,
    code::CodeStyle,
    file_link::ProjectFileLinks,
    find_in_chat::Hit,
    markdown::{Block, InlineCode, Kept, Scope, TEXT_SIZE, parse, render},
    selection::TextSelection,
};

const SQUARE: &str = r#"<svg width="100" height="50"><rect width="40" height="40"/></svg>"#;

struct Reply {
    text: String,
    folder: PathBuf,
    width: f32,
    kept: Kept,
    selection: TextSelection,
    seen: Rc<RefCell<Vec<Pictures>>>,
}

impl Render for Reply {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let seen = self.seen.clone();
        let act: OnAct = Rc::new(move |_: usize, act: Act, _: &mut Window, _: &mut App| {
            if let Act::SeePictures(pictures) = act {
                seen.borrow_mut().push(pictures);
            }
        });
        let scope = Scope {
            style: &CodeStyle::kratos(theme::Appearance::Dark),
            act: &act,
            copied: None,
            code: InlineCode::Plain,
            text_size: TEXT_SIZE,
            files: &ProjectFileLinks::nowhere(),
            thread: ThreadRules {
                folder: &self.folder,
                ..ThreadRules::nowhere()
            },
            selection: Some(&self.selection),
            kept: &self.kept,
            peek: None,
        };
        div()
            .w(px(self.width))
            .child(render(&self.text, (0, 0), &scope))
    }
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
    }
    cx.run_until_parked();
}

fn open<'a>(
    text: &str,
    (folder, width): (&Path, f32),
    cx: &'a mut TestAppContext,
) -> (gpui::Entity<Reply>, &'a mut VisualTestContext) {
    let (reply, cx) = cx.add_window_view(|_, _| Reply {
        text: text.to_owned(),
        folder: folder.to_path_buf(),
        width,
        kept: Kept::default(),
        selection: TextSelection::default(),
        seen: Rc::default(),
    });
    settle(cx);
    (reply, cx)
}

fn picture_in(
    text: &str,
    folder: &Path,
    cx: &mut TestAppContext,
) -> Result<Bounds<Pixels>, &'static str> {
    let (_, cx) = open(text, (folder, 600.), cx);
    if let Some(bounds) = cx.debug_bounds("reply-picture") {
        return Ok(bounds);
    }
    let cards = ["unreadable-picture", "web-picture"];
    let card = cards
        .into_iter()
        .find(|card| cx.debug_bounds(card).is_some());
    Err(card.unwrap_or("nothing"))
}

fn save(path: &Path, width: u32, height: u32) {
    image::RgbaImage::new(width, height)
        .save(path)
        .expect("a saved picture");
}

fn image(alt: &str, address: &str) -> Block {
    Block::Image {
        alt: alt.to_owned().into(),
        src: Picture::of(address),
    }
}

fn words(block: &Block) -> &str {
    match block {
        Block::Paragraph(inline) => &inline.text,
        _ => panic!("words, not {block:?}"),
    }
}

#[test]
fn a_picture_on_its_own_line_is_a_picture() {
    assert_eq!(
        parse("![The `new` *chart*](out/chart.png \"Title\")"),
        [image("The new chart", "out/chart.png")]
    );
    assert_eq!(
        parse("- ![a](a.png)"),
        [Block::List {
            start: None,
            items: vec![vec![image("a", "a.png")]],
        }]
    );
}

#[test]
fn a_picture_inside_a_sentence_splits_it_and_keeps_its_marks() {
    let blocks = parse("**Before ![a](a.png) after**\n![b](b.svg)\nthe end.");
    let [Block::Pieces(pieces)] = blocks.as_slice() else {
        panic!("one block of pieces, not {blocks:?}");
    };
    assert_eq!(words(&pieces[0]), "Before");
    assert_eq!(pieces[1], image("a", "a.png"));
    assert_eq!(words(&pieces[2]), "after");
    assert_eq!(pieces[3], image("b", "b.svg"));
    assert_eq!(words(&pieces[4]), "the end.");
    for (piece, length) in [(&pieces[0], 6), (&pieces[2], 5)] {
        let Block::Paragraph(inline) = piece else {
            panic!("a paragraph");
        };
        assert_eq!(inline.marks, [(0..length, crate::markdown::Mark::Strong)]);
    }
}

#[test]
fn a_web_picture_inside_a_link_or_a_heading_is_a_link() {
    let badge = "[![build](https://example.com/b.svg)](https://example.com/ci)";
    for (text, address) in [
        (badge.to_owned(), "https://example.com/ci"),
        (
            "# ![build](https://example.com/b.svg)".to_owned(),
            "https://example.com/b.svg",
        ),
    ] {
        let blocks = parse(&text);
        let (Block::Paragraph(inline) | Block::Heading(_, inline)) = &blocks[0] else {
            panic!("words, not {blocks:?}");
        };
        assert_eq!(inline.text, "build");
        let link = crate::markdown::Mark::Link(address.to_owned());
        assert_eq!(inline.marks, [(0..5, link)]);
    }
}

#[test]
fn a_windows_path_keeps_its_backslashes() {
    for text in [
        r"![a](C:\work\.cache\_a.png)",
        r#"![a](C:\work\.cache\_a.png "Title")"#,
        r"![a](<C:\work\.cache\_a.png>)",
    ] {
        assert_eq!(parse(text), [image("a", r"C:\work\.cache\_a.png")]);
    }
}

#[test]
fn only_paths_on_this_computer_are_read() {
    let folder = Path::new("project");
    assert_eq!(on_disk("a%20b.png", folder), Some(folder.join("a b.png")));
    assert_eq!(on_disk("a.png", Path::new("")), None);
    for address in [
        "//example.com/a.png",
        r"\\example.com\share\a.png",
        r"/\example.com\a.png",
        "%5C%5Cexample.com/a.png",
        "file:////example.com/a.png",
    ] {
        assert_eq!(on_disk(address, folder), None, "{address}");
    }
}

#[test]
fn an_svg_fence_is_a_drawing_once_its_svg_is_finished() {
    let whole = format!("```svg\n{SQUARE}\n```");
    assert!(matches!(
        &parse(&whole)[..],
        [Block::Svg { text, .. }] if text == SQUARE
    ));
    for unfinished in [
        "```svg\n<svg width=\"10\"><path",
        "```svg\n```",
        "```svg\nwords\n```",
        "```xml\n<svg></svg>\n```",
    ] {
        let blocks = parse(unfinished);
        assert!(matches!(blocks[..], [Block::Code { .. }]), "{unfinished}");
    }
}

#[gpui::test]
fn local_pictures_are_drawn_from_every_kind_of_path(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a folder");
    fs::create_dir(folder.path().join("out")).expect("a folder inside");
    let path = folder.path().join("out/my chart.png");
    save(&path, 60, 40);
    fs::write(folder.path().join("a.svg"), SQUARE).expect("a saved svg");
    let whole = path.to_string_lossy().into_owned();
    let as_url = format!(
        "file:///{}",
        whole
            .trim_start_matches('/')
            .replace('\\', "/")
            .replace(' ', "%20")
    );
    for (address, width) in [
        ("out/my%20chart.png", 60.),
        ("<./out/my chart.png>", 60.),
        (&format!("<{whole}>"), 60.),
        (&as_url, 60.),
        ("a.svg", 100.),
    ] {
        let drawn = picture_in(&format!("![Chart]({address})"), folder.path(), cx);
        let drawn = drawn.unwrap_or_else(|card| panic!("{address} shows {card}"));
        assert_eq!(drawn.size.width, px(width), "{address}");
    }
}

#[gpui::test]
fn data_uris_are_drawn(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("a.png");
    save(&path, 60, 40);
    let png = BASE64_STANDARD.encode(fs::read(&path).expect("the picture"));
    let svg = BASE64_STANDARD.encode(SQUARE);
    let escaped = SQUARE
        .replace('<', "%3C")
        .replace('>', "%3E")
        .replace(' ', "%20");
    for (address, width) in [
        (format!("data:image/png;base64,{png}"), 60.),
        (format!("data:image/svg+xml;base64,{svg}"), 100.),
        (format!("data:image/svg+xml;utf8,{escaped}"), 100.),
    ] {
        let drawn = picture_in(&format!("![]({address})"), Path::new(""), cx);
        assert_eq!(drawn.map(|bounds| bounds.size.width), Ok(px(width)));
    }
}

#[gpui::test]
fn a_picture_that_cannot_be_read_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a folder");
    fs::write(folder.path().join("broken.png"), "words").expect("a file");
    fs::write(folder.path().join("broken.svg"), "<svg><path</svg>").expect("a file");
    for address in [
        "gone.png",
        "broken.png",
        "broken.svg",
        "data:image/png;base64,AAAA",
        "//example.com/a.png",
    ] {
        let drawn = picture_in(&format!("![Chart]({address})"), folder.path(), cx);
        assert_eq!(drawn, Err("unreadable-picture"), "{address}");
    }
}

#[gpui::test]
fn a_web_picture_is_a_card_that_opens_the_browser_and_loads_nothing(cx: &mut TestAppContext) {
    let address = "https://example.com/shots/one.png?size=2";
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    cx.update(|cx| {
        cx.set_http_client(gpui::http_client::FakeHttpClient::create(move |_| {
            counted.fetch_add(1, Ordering::Relaxed);
            async { Ok(gpui::http_client::Response::new(Default::default())) }
        }));
    });
    let (_, cx) = open(
        &format!("![The shot]({address})"),
        (Path::new(""), 600.),
        cx,
    );
    let card = cx.debug_bounds("web-picture").expect("a card");
    assert_eq!(cx.opened_url(), None);
    cx.simulate_click(card.center(), Modifiers::none());
    assert_eq!(cx.opened_url().as_deref(), Some(address));
    assert_eq!(count.load(Ordering::Relaxed), 0);
    assert_eq!(Picture::of(address).name(), "one.png");
}

#[gpui::test]
fn a_large_picture_keeps_its_shape_inside_the_column(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a folder");
    save(&folder.path().join("tall.png"), 500, 1000);
    save(&folder.path().join("wide.png"), 1200, 300);
    let tall = picture_in("![](tall.png)", folder.path(), cx).expect("a picture");
    assert!(tall.size.height <= px(PICTURE_HEIGHT));
    assert!((tall.size.height / tall.size.width - 2.).abs() < 0.05);
    let wide = picture_in("![](wide.png)", folder.path(), cx).expect("a picture");
    assert_eq!(wide.size.width, px(600.));
    assert!((wide.size.width / wide.size.height - 4.).abs() < 0.05);
}

#[gpui::test]
fn clicking_a_local_picture_asks_to_see_it_bigger(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().expect("a folder");
    save(&folder.path().join("a.png"), 60, 40);
    let (reply, cx) = open("![Chart](a.png)", (folder.path(), 600.), cx);
    let picture = cx.debug_bounds("reply-picture").expect("a picture");
    cx.simulate_click(picture.center(), Modifiers::none());
    let seen = reply.read_with(cx, |reply, _| reply.seen.borrow().clone());
    let file = attached::file(&folder.path().join("a.png"));
    assert_eq!(seen, [Pictures::opened_at(0, &[file])]);
}

#[gpui::test]
fn an_svg_fence_turns_between_its_drawing_and_its_code(cx: &mut TestAppContext) {
    let text = format!("```svg\n{SQUARE}\n```");
    let (_, cx) = open(&text, (Path::new(""), 600.), cx);
    for is_drawn in [true, false, true] {
        assert_eq!(cx.debug_bounds("svg-preview").is_some(), is_drawn);
        let turn = cx.debug_bounds("svg-look").expect("a button");
        cx.simulate_click(turn.center(), Modifiers::none());
        settle(cx);
    }
}

#[gpui::test]
fn an_svg_still_being_written_or_broken_stays_code(cx: &mut TestAppContext) {
    let cut = SQUARE.len() - 6;
    let (reply, cx) = open(
        &format!("```svg\n{}", &SQUARE[..cut]),
        (Path::new(""), 600.),
        cx,
    );
    assert!(cx.debug_bounds("svg-look").is_none());
    for (text, is_drawn) in [(SQUARE, true), ("<svg><path</svg>", false)] {
        reply.update(cx, |reply, cx| {
            reply.text = format!("```svg\n{text}\n```");
            cx.notify();
        });
        settle(cx);
        assert_eq!(cx.debug_bounds("svg-preview").is_some(), is_drawn);
        assert_eq!(cx.debug_bounds("svg-look").is_some(), is_drawn);
    }
}

#[gpui::test]
fn finding_words_in_a_drawings_code_shows_the_code(cx: &mut TestAppContext) {
    let text = format!("```svg\n{SQUARE}\n```");
    let (reply, cx) = open(&text, (Path::new(""), 600.), cx);
    let hit = Hit {
        text: TextId {
            block: 1,
            ..TextId::default()
        },
        range: 1..4,
    };
    for (current, is_drawn) in [(Some(hit), false), (None, true)] {
        reply.update(cx, |reply, cx| {
            reply.selection.mark_matches("svg".into(), current);
            cx.notify();
        });
        settle(cx);
        assert_eq!(cx.debug_bounds("svg-preview").is_some(), is_drawn);
    }
}
