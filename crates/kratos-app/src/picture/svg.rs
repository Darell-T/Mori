use std::io;

use gpui::{SvgRenderer, size};

use super::{Seen, paper_behind};

const ELEMENTS_THAT_LOAD: [&str; 2] = ["image", "feimage"];

pub(crate) fn is_whole(text: &str) -> bool {
    text.trim_end().ends_with("</svg>") && is_safe(text)
}

pub(super) fn seen(bytes: &[u8], largest_side: u32, svgs: &SvgRenderer) -> io::Result<Seen> {
    let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    if !is_safe(text) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let draw = |scale| {
        svgs.render_single_frame(bytes, scale)
            .map_err(io::Error::other)
    };
    let mut image = draw(1.)?;
    let drawn = image.size(0).map(|side| side.0 as f32);
    let largest = drawn.width.max(drawn.height);
    if largest > largest_side as f32 {
        image = draw(largest_side as f32 / largest)?;
    }
    Ok(Seen {
        paper: paper_behind(&image),
        size: size(
            drawn.width / gpui::SMOOTH_SVG_SCALE_FACTOR,
            drawn.height / gpui::SMOOTH_SVG_SCALE_FACTOR,
        ),
        image,
    })
}

fn is_safe(text: &str) -> bool {
    root(text).is_some_and(|root| tag_name(root) == "svg")
        && !text.contains("<!ENTITY")
        && text.split('<').skip(1).all(loads_nothing)
}

fn root(text: &str) -> Option<&str> {
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        let after = if let Some(comment) = rest.strip_prefix("<!--") {
            comment.split_once("-->")
        } else if rest.starts_with("<?") || rest.starts_with("<!") {
            rest.split_once('>')
        } else {
            return rest.strip_prefix('<');
        };
        rest = after?.1.trim_start();
    }
}

fn tag_name(tag: &str) -> &str {
    let end = tag.find(|letter: char| letter.is_whitespace() || matches!(letter, '>' | '/'));
    let name = &tag[..end.unwrap_or(tag.len())];
    name.rsplit(':').next().unwrap_or(name)
}

fn loads_nothing(tag: &str) -> bool {
    let name = tag_name(tag).to_ascii_lowercase();
    !ELEMENTS_THAT_LOAD.contains(&name.as_str())
        || tag.split("href").skip(1).all(|value| {
            let value = value.trim_start_matches(|letter: char| {
                letter.is_whitespace() || "='\"".contains(letter)
            });
            value.starts_with('#') || value.starts_with("data:")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_finished_svg_document_is_whole() {
        for whole in [
            "<svg></svg>",
            "<?xml version=\"1.0\"?>\n<!-- a > b -->\n<!DOCTYPE svg>\n<svg viewBox=\"0 0 1 1\">\n</svg>\n",
        ] {
            assert!(is_whole(whole), "{whole}");
        }
        for not_whole in [
            "",
            "<svg",
            "<svg><path d=\"M0 0\"/>",
            "words </svg>",
            "<svgs></svg>",
            "<!-- <svg></svg>",
        ] {
            assert!(!is_whole(not_whole), "{not_whole}");
        }
    }

    #[test]
    fn an_svg_that_reaches_for_another_file_is_refused() {
        let with = |inside: &str| format!("<svg>{inside}</svg>");
        assert!(is_whole(&with(
            "<image href=\"data:image/png;base64,AA\"/>"
        )));
        assert!(is_whole(&with(
            "<use href=\"#a\"/><a href=\"https://example.com\">x</a>"
        )));
        for inside in [
            r#"<image href="\\example.com\share\a.png"/>"#,
            r#"<image xlink:href = 'C:\secret.png'/>"#,
            r#"<s:image href="&#92;&#92;example.com\a.png"/>"#,
            r#"<filter><feImage href="//example.com/a.png"/></filter>"#,
            r#"<!ENTITY a "b">"#,
        ] {
            assert!(!is_whole(&with(inside)), "{inside}");
        }
    }
}
