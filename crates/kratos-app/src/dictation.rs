use async_channel::{Receiver, Sender};

#[cfg(windows)]
mod windows;

pub(crate) const AVAILABLE: bool = cfg!(windows);
const FAILED: &str = "Dictation couldn't start";

#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "Only Windows produces speech events")
)]
pub(crate) enum Event {
    Listening,
    Interim(String),
    Final(String),
    Stopped,
    Failed(&'static str),
}

#[derive(Default)]
pub(crate) enum Backend {
    #[default]
    System,
    #[cfg(test)]
    Scripted(Sender<(Sender<Event>, Receiver<()>)>),
}

impl Backend {
    pub(crate) fn available(&self) -> bool {
        match self {
            Self::System => AVAILABLE,
            #[cfg(test)]
            Self::Scripted(_) => true,
        }
    }

    pub(crate) fn start(&self) -> (Receiver<Event>, Sender<()>) {
        let (events, stream) = async_channel::unbounded();
        let (stop, stopped) = async_channel::bounded(1);
        match self {
            #[cfg(windows)]
            Self::System => windows::start(events, stopped),
            #[cfg(not(windows))]
            Self::System => {
                drop(stopped);
                let _ = events.try_send(Event::Failed(FAILED));
            }
            #[cfg(test)]
            Self::Scripted(sessions) => {
                let _ = sessions.try_send((events, stopped));
            }
        }
        (stream, stop)
    }
}

pub(crate) fn dictated_suffix(current: &str, spoken: &str) -> String {
    let phrase = spoken.trim();
    if phrase.is_empty() || current.is_empty() || current.ends_with(char::is_whitespace) {
        phrase.to_owned()
    } else {
        format!(" {phrase}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictated_phrases_preserve_the_draft_and_add_only_missing_spaces() {
        for (draft, spoken, suffix) in [
            ("", "  Hello ", "Hello"),
            ("Bonjour", " monde ", " monde"),
            ("Hello ", "world", "world"),
            ("a\n", "next", "next"),
            ("a\u{2003}", "next", "next"),
            ("Hello", "  ", ""),
        ] {
            assert_eq!(dictated_suffix(draft, spoken), suffix);
        }
    }
}
