use gpui::SharedString;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kept<T> {
    #[default]
    NotRead,
    CouldNotRead(SharedString),
    Read(T),
    NotSaved {
        saved: T,
        problem: SharedString,
    },
}

impl<T> Kept<T> {
    pub(crate) fn saved(&self) -> Option<&T> {
        match self {
            Self::Read(saved) | Self::NotSaved { saved, .. } => Some(saved),
            Self::NotRead | Self::CouldNotRead(_) => None,
        }
    }

    pub(crate) fn problem(&self) -> Option<&SharedString> {
        match self {
            Self::CouldNotRead(problem) | Self::NotSaved { problem, .. } => Some(problem),
            Self::NotRead | Self::Read(_) => None,
        }
    }

    pub(crate) fn fail(&mut self, problem: SharedString) {
        *self = match std::mem::take(self) {
            Self::Read(saved) | Self::NotSaved { saved, .. } => Self::NotSaved { saved, problem },
            Self::NotRead | Self::CouldNotRead(_) => Self::CouldNotRead(problem),
        };
    }
}
