use std::{ops::Range, rc::Rc};

use gpui::{
    Div, FontStyle, HighlightStyle, Hsla, InteractiveElement, ParentElement, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledText, combine_highlights,
    div, px, rgb,
};

use crate::{
    language::{self, Carry, Language, PLAIN},
    theme::{self, Appearance},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    Keyword,
    Type,
    Function,
    String,
    Number,
    Comment,
    Operator,
    Punctuation,
    Property,
    SelfValue,
    Constant,
    Boolean,
}

impl Token {
    pub(crate) const ALL: [(Self, &'static str); 12] = [
        (Self::Keyword, "keyword"),
        (Self::Type, "type"),
        (Self::Function, "function"),
        (Self::String, "string"),
        (Self::Number, "number"),
        (Self::Comment, "comment"),
        (Self::Operator, "operator"),
        (Self::Punctuation, "punctuation"),
        (Self::Property, "property"),
        (Self::SelfValue, "variable.special"),
        (Self::Constant, "constant"),
        (Self::Boolean, "boolean"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Paint {
    pub(crate) color: Hsla,
    pub(crate) italic: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CodeStyle {
    pub(crate) language: &'static Language,
    pub(crate) font: SharedString,
    pub(crate) size: f32,
    pub(crate) spacing: f32,
    pub(crate) terminal_font: SharedString,
    pub(crate) terminal_size: f32,
    pub(crate) palette: CodePalette,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CodePalette {
    pub(crate) plain: Hsla,
    pub(crate) line_number: Hsla,
    pub(crate) surface: Hsla,
    pub(crate) tokens: [Paint; 12],
    pub(crate) ansi: [Hsla; 16],
}

struct Colors {
    plain: u32,
    tokens: [(u32, bool); 12],
    ansi: [u32; 16],
}

const DARK: Colors = Colors {
    plain: 0xCFC9BC,
    tokens: [
        (0xD7A26E, false),
        (0x8DBDAE, false),
        (0xE8DCC2, false),
        (0xAFC98D, false),
        (0xC9A0DC, false),
        (0x7D786E, true),
        (0xC2A27E, false),
        (0x8F897E, false),
        (0x82A8E6, false),
        (0xD7A26E, true),
        (0xC9A0DC, false),
        (0xC9A0DC, false),
    ],
    ansi: [
        0x3A3731, 0xF07A68, 0x8FCB8A, 0xE3C07A, 0x82A8E6, 0xC79BD8, 0x74C2BC, 0xCFC9BA, 0x6B665C,
        0xFF9A86, 0xAADFA4, 0xF5D597, 0xA3C0F2, 0xDDB6EA, 0x96DAD4, 0xF2EEE3,
    ],
};

const LIGHT: Colors = Colors {
    plain: 0x3E3A32,
    tokens: [
        (0x9C5A1A, false),
        (0x2B7064, false),
        (0x2A2620, false),
        (0x4E7A2A, false),
        (0x8346A0, false),
        (0x8C867A, true),
        (0x87643C, false),
        (0x7A7468, false),
        (0x2F5DA8, false),
        (0x9C5A1A, true),
        (0x8346A0, false),
        (0x8346A0, false),
    ],
    ansi: [
        0x22201B, 0xB8432F, 0x3E7D35, 0x8A6A00, 0x2F5DA8, 0x8346A0, 0x23766F, 0x7A7468, 0x5C584F,
        0xCC5540, 0x4B9442, 0xA37E00, 0x3F70C2, 0x9A5BB8, 0x2E8D85, 0xA39D90,
    ],
};

impl CodePalette {
    pub(crate) fn for_appearance(appearance: Appearance) -> Self {
        let (colors, palette, surface) = match appearance {
            Appearance::Dark => (&DARK, theme::Palette::KRATOS_DARK, 0x11110F),
            Appearance::Light => (&LIGHT, theme::Palette::KRATOS_LIGHT, 0xF7F5EF),
        };
        let color = |hex: u32| -> Hsla { rgb(hex).into() };
        Self {
            plain: color(colors.plain),
            line_number: palette.text_faint.into(),
            surface: color(surface),
            tokens: colors.tokens.map(|(hex, italic)| Paint {
                color: color(hex),
                italic,
            }),
            ansi: colors.ansi.map(color),
        }
    }
}

impl std::ops::Deref for CodeStyle {
    type Target = CodePalette;

    fn deref(&self) -> &CodePalette {
        &self.palette
    }
}

impl CodeStyle {
    #[cfg(test)]
    pub(crate) fn kratos(appearance: Appearance) -> Self {
        Self::new(CodePalette::for_appearance(appearance))
    }

    pub(crate) fn new(palette: CodePalette) -> Self {
        Self {
            language: &PLAIN,
            font: theme::MONO_FONT.into(),
            size: 12.5,
            spacing: 1.6,
            terminal_font: theme::MONO_FONT.into(),
            terminal_size: 13.,
            palette,
        }
    }

    pub(crate) fn scaled(self) -> Self {
        Self {
            size: crate::text_size::scaled(self.size),
            ..self
        }
    }

    pub(crate) fn paint(&self, token: Token) -> Paint {
        self.tokens[token as usize]
    }

    pub(crate) fn line_height(&self) -> f32 {
        (self.size * self.spacing).round()
    }

    pub(crate) fn reading(&self, language: Option<&'static Language>) -> Self {
        Self {
            language: language.unwrap_or(&PLAIN),
            ..self.clone()
        }
    }

    pub(crate) fn command(&self, text: SharedString) -> StyledText {
        let tokens = language::highlight_command(&text);
        StyledText::new(text).with_highlights(self.highlights(&tokens))
    }

    pub(crate) fn line(&self, text: &str, mark: Option<(Range<usize>, Hsla)>) -> StyledText {
        self.next_line(text, mark, &mut Carry::Nothing)
    }

    pub(crate) fn next_line(
        &self,
        text: &str,
        mark: Option<(Range<usize>, Hsla)>,
        carry: &mut Carry,
    ) -> StyledText {
        let tokens = tokens(text, self.language, carry);
        let mut highlights: Vec<_> = self.highlights(&tokens).collect();
        if let Some((range, background)) = mark.filter(|(range, _)| !range.is_empty()) {
            highlights = with_background(highlights, range, background);
        }
        StyledText::new(SharedString::from(text.to_owned())).with_highlights(highlights)
    }

    fn highlights(
        &self,
        tokens: &[(Range<usize>, Token)],
    ) -> impl Iterator<Item = (Range<usize>, HighlightStyle)> {
        tokens.iter().map(|(range, token)| {
            let paint = self.paint(*token);
            let style = HighlightStyle {
                color: Some(paint.color),
                font_style: paint.italic.then_some(FontStyle::Italic),
                ..HighlightStyle::default()
            };
            (range.clone(), style)
        })
    }

    pub(crate) fn painted(&self, line: &CodeLine, fades: Vec<(Range<usize>, f32)>) -> StyledText {
        let words = StyledText::new(line.text.clone());
        let tokens = self.highlights(&line.tokens);
        if fades.is_empty() {
            return words.with_highlights(tokens);
        }
        let fades = fades.into_iter().map(|(range, shown)| {
            let style = HighlightStyle {
                fade_out: Some(1. - shown),
                ..HighlightStyle::default()
            };
            (range, style)
        });
        words.with_highlights(combine_highlights(tokens, fades))
    }
}

fn tokens(
    text: &str,
    language: &'static Language,
    carry: &mut Carry,
) -> Vec<(Range<usize>, Token)> {
    #[cfg(test)]
    crate::perf::count(crate::perf::Counted::HighlightedLine);
    language::highlight(text, language, carry)
}

#[derive(Clone, Debug)]
pub(crate) struct CodeLine {
    pub(crate) text: SharedString,
    tokens: Rc<[(Range<usize>, Token)]>,
    carry: Carry,
}

pub(crate) fn read_lines(
    text: &str,
    language: &'static Language,
    before: &[CodeLine],
) -> Vec<CodeLine> {
    fn shown(line: &str) -> &str {
        if line.is_empty() { " " } else { line }
    }
    let mut lines: Vec<CodeLine> = text
        .lines()
        .map(shown)
        .zip(before)
        .take_while(|(line, known)| *line == known.text.as_ref())
        .map(|(_, known)| known.clone())
        .collect();
    let mut carry = lines.last().map_or(Carry::Nothing, |line| line.carry);
    for line in text.lines().map(shown).skip(lines.len()) {
        let tokens = tokens(line, language, &mut carry).into();
        lines.push(CodeLine {
            text: SharedString::from(line.to_owned()),
            tokens,
            carry,
        });
    }
    lines
}

pub(crate) struct Columns {
    surface: Hsla,
    pub(crate) gutter: Div,
    pub(crate) code: Div,
}

impl Columns {
    pub(crate) fn new(style: &CodeStyle) -> Self {
        let column = || {
            div()
                .flex()
                .flex_col()
                .font_family(style.font.clone())
                .text_size(px(style.size))
        };
        Self {
            surface: style.surface,
            gutter: column(),
            code: column(),
        }
    }

    pub(crate) fn row(self, gutter: Div, code: Div) -> Self {
        Self {
            surface: self.surface,
            gutter: self.gutter.child(gutter),
            code: self.code.child(code),
        }
    }

    pub(crate) fn scrolling(self, scroll: &ScrollHandle) -> Stateful<Div> {
        Self::page(scroll, self.surface, self.sideways("code-columns"))
    }

    pub(crate) fn beside(old: Self, new: Self, scroll: &ScrollHandle) -> Stateful<Div> {
        Self::page(
            scroll,
            old.surface,
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .child(old.sideways("old-code"))
                .child(div().w(px(1.)).flex_none().bg(theme::divider()))
                .child(new.sideways("new-code")),
        )
    }

    fn sideways(self, id: &'static str) -> Div {
        let mut code = div()
            .id(id)
            .flex_1()
            .min_w_0()
            .flex()
            .overflow_x_scroll()
            .child(self.code.flex_none().min_w_full());
        code.style().restrict_scroll_to_axis = Some(true);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .child(self.gutter.flex_none())
            .child(code)
    }

    fn page(scroll: &ScrollHandle, surface: Hsla, rows: Div) -> Stateful<Div> {
        let mut page = div()
            .id("code-page")
            .bg(surface)
            .track_scroll(scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(div().flex().py(px(8.)).child(rows));
        page.style().restrict_scroll_to_axis = Some(true);
        page
    }
}

pub(crate) fn interval_cuts<T>(
    bounds: Range<usize>,
    spans: &[(Range<usize>, T)],
) -> Vec<Range<usize>> {
    let mut cuts = Vec::with_capacity(2 + spans.len() * 2);
    cuts.extend([bounds.start, bounds.end]);
    for (range, _) in spans {
        cuts.extend([range.start, range.end]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter(|pair| pair[0] < pair[1])
        .map(|pair| pair[0]..pair[1])
        .collect()
}

pub(crate) fn covering<'a, T>(
    spans: &'a [(Range<usize>, T)],
    piece: &Range<usize>,
) -> impl Iterator<Item = &'a T> {
    spans
        .iter()
        .filter(move |(range, _)| range.start <= piece.start && piece.end <= range.end)
        .map(|(_, value)| value)
}

fn with_background(
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    range: Range<usize>,
    background: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    interval_cuts(range.clone(), &highlights)
        .into_iter()
        .filter_map(|piece| {
            let style = covering(&highlights, &piece).next().copied();
            let marked = range.start <= piece.start && piece.end <= range.end;
            if style.is_none() && !marked {
                return None;
            }
            let mut style = style.unwrap_or_default();
            if marked {
                style.background_color = Some(background);
            }
            Some((piece, style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_is_colored_by_kind() {
        let line = r#"    pub fn card(&self) -> Div { self.go(WIDTH, 1.5, "a", true).x } // done"#;
        let rust = Language::named("rust").expect("Rust");
        let kinds: Vec<(&str, Token)> = language::highlight(line, rust, &mut Carry::Nothing)
            .into_iter()
            .map(|(range, token)| (&line[range], token))
            .collect();
        assert_eq!(
            kinds,
            [
                ("pub", Token::Keyword),
                ("fn", Token::Keyword),
                ("card", Token::Function),
                ("(", Token::Punctuation),
                ("&", Token::Operator),
                ("self", Token::SelfValue),
                (")", Token::Punctuation),
                ("->", Token::Operator),
                ("Div", Token::Type),
                ("{", Token::Punctuation),
                ("self", Token::SelfValue),
                (".", Token::Punctuation),
                ("go", Token::Function),
                ("(", Token::Punctuation),
                ("WIDTH", Token::Constant),
                (",", Token::Punctuation),
                ("1.5", Token::Number),
                (",", Token::Punctuation),
                ("\"a\"", Token::String),
                (",", Token::Punctuation),
                ("true", Token::Boolean),
                (")", Token::Punctuation),
                (".", Token::Punctuation),
                ("x", Token::Property),
                ("}", Token::Punctuation),
                ("// done", Token::Comment),
            ]
        );
    }

    #[test]
    fn code_read_in_one_theme_is_painted_in_the_colors_of_another() {
        let lines = read_lines("let a = 1;", Language::named("rust").expect("Rust"), &[]);
        let colors = |appearance| {
            let style = CodeStyle::kratos(appearance);
            style
                .highlights(&lines[0].tokens)
                .map(|(_, style)| style.color)
                .collect::<Vec<_>>()
        };
        assert!(!colors(Appearance::Dark).is_empty());
        assert_ne!(colors(Appearance::Dark), colors(Appearance::Light));
    }

    #[test]
    fn command_flags_and_names_stand_out_in_both_palettes() {
        let tokens = language::highlight_command("cargo test --locked");
        for appearance in [Appearance::Dark, Appearance::Light] {
            let style = CodeStyle::kratos(appearance);
            let colors: Vec<_> = style
                .highlights(&tokens)
                .map(|(_, paint)| paint.color)
                .collect();
            assert_eq!(
                colors,
                [
                    Some(style.paint(Token::Function).color),
                    Some(style.paint(Token::Property).color)
                ]
            );
            assert!(!colors.contains(&Some(style.plain)));
        }
    }

    #[test]
    fn every_token_is_painted_in_its_own_color() {
        for (index, (token, _)) in Token::ALL.into_iter().enumerate() {
            assert_eq!(token as usize, index);
        }
    }

    #[test]
    fn code_that_grows_reads_only_its_new_lines_and_keeps_an_open_comment() {
        let rust = Language::named("rust").expect("Rust");
        let before = read_lines("let a = 1;\n/* open\nstill", rust, &[]);
        let grown = "let a = 1;\n/* open\nstill open */ let b\nfn c()";
        let read = crate::perf::work_done_by(|| {
            let now = read_lines(grown, rust, &before);
            let whole = read_lines(grown, rust, &[]);
            assert_eq!(format!("{now:?}"), format!("{whole:?}"));
        });
        assert_eq!(read.of(crate::perf::Counted::HighlightedLine), 2 + 4);
    }

    #[test]
    fn a_background_splits_the_colors_it_crosses() {
        let style = HighlightStyle {
            color: Some(Hsla::white()),
            ..HighlightStyle::default()
        };
        let pieces = with_background(vec![(0..6, style)], 3..9, Hsla::black());
        let ranges: Vec<_> = pieces.iter().map(|(range, _)| range.clone()).collect();
        assert_eq!(ranges, [0..3, 3..6, 6..9]);
        assert_eq!(pieces[0].1.background_color, None);
        assert_eq!(pieces[1].1.color, Some(Hsla::white()));
        assert!(pieces[1].1.background_color.is_some() && pieces[2].1.background_color.is_some());
    }
}
