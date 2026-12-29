use std::{
    borrow::Cow,
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
};

use base64::{
    Engine as _,
    alphabet::STANDARD,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use gpui::{App, Asset};
use percent_encoding::percent_decode_str;

use super::{Seen, read, seen};

const LARGEST_SIDE: u32 = 1600;
const MOST_WRITTEN_BYTES: usize = 8 * 1024 * 1024;
const MOST_WRITTEN_LETTERS: usize = MOST_WRITTEN_BYTES * 3;
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Written {
    id: u64,
    words: Arc<str>,
}

impl Written {
    pub(crate) fn new(words: &str) -> Option<Self> {
        if words.len() > MOST_WRITTEN_LETTERS {
            return None;
        }
        let mut hasher = DefaultHasher::new();
        words.hash(&mut hasher);
        Some(Self {
            id: hasher.finish(),
            words: words.into(),
        })
    }
}

impl Hash for Written {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    File {
        path: PathBuf,
        reply: (usize, usize),
    },
    DataUri(Written),
    Svg(Written),
}

pub(crate) enum InReply {}

impl Asset for InReply {
    type Source = Source;
    type Output = Option<Seen>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let svgs = cx.svg_renderer();
        async move {
            let bytes = match &source {
                Source::File { path, .. } => Cow::Owned(read(path).ok()?),
                Source::DataUri(uri) => Cow::Owned(decoded(&uri.words)?),
                Source::Svg(text) => Cow::Borrowed(text.words.as_bytes()),
            };
            seen(&bytes, LARGEST_SIDE, &svgs).ok()
        }
    }
}

fn decoded(uri: &str) -> Option<Vec<u8>> {
    let (kind, body) = uri.split_once(',')?;
    let kind = kind.to_ascii_lowercase();
    if !kind.starts_with("data:image/") {
        return None;
    }
    let mut bytes: Vec<u8> = percent_decode_str(body).collect();
    if kind.ends_with(";base64") {
        bytes.retain(|letter| !letter.is_ascii_whitespace());
        bytes = BASE64.decode(bytes).ok()?;
    }
    (bytes.len() <= MOST_WRITTEN_BYTES).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_uri_is_read_in_each_way_it_can_be_written() {
        for uri in [
            "data:image/svg+xml;utf8,<svg></svg>",
            "data:image/svg+xml,%3Csvg%3E%3C/svg%3E",
            "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=",
            "DATA:image/svg+xml;charset=utf-8;BASE64,PHN2Zz48%0AL3N2Zz4",
        ] {
            assert_eq!(decoded(uri).as_deref(), Some(&b"<svg></svg>"[..]), "{uri}");
        }
        for uri in [
            "data:image/png;base64,***",
            "data:text/html,<svg></svg>",
            "data:image/png",
        ] {
            assert_eq!(decoded(uri), None, "{uri}");
        }
    }

    #[test]
    fn a_data_uri_that_is_too_large_is_not_kept() {
        let too_large = "a".repeat(MOST_WRITTEN_LETTERS + 1);
        assert_eq!(Written::new(&too_large), None);
        let uri = format!("data:image/png,{}", "a".repeat(MOST_WRITTEN_BYTES + 1));
        assert_eq!(decoded(&uri), None);
    }
}
