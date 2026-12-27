use std::cell::Cell;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TextSize {
    Small,
    #[default]
    Normal,
    Large,
    Larger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SizeStep {
    Bigger,
    Smaller,
}

thread_local! {
    static CURRENT: Cell<TextSize> = const { Cell::new(TextSize::Normal) };
}

impl TextSize {
    pub(crate) const ALL: [Self; 4] = [Self::Small, Self::Normal, Self::Large, Self::Larger];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Small => "Small",
            Self::Normal => "Normal",
            Self::Large => "Large",
            Self::Larger => "Larger",
        }
    }

    pub(crate) fn points(self) -> f32 {
        match self {
            Self::Small => 13.,
            Self::Normal => 14.,
            Self::Large => 16.,
            Self::Larger => 18.,
        }
    }

    pub(crate) fn stepped(self, step: SizeStep) -> Self {
        let at = self as usize;
        let next = match step {
            SizeStep::Bigger => at + 1,
            SizeStep::Smaller => at.saturating_sub(1),
        };
        Self::ALL.get(next).copied().unwrap_or(self)
    }
}

pub(crate) fn set(size: TextSize) {
    CURRENT.set(size);
}

pub(crate) fn scaled(length: f32) -> f32 {
    length * CURRENT.get().points() / TextSize::Normal.points()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_stops_at_both_ends() {
        assert_eq!(TextSize::Normal.stepped(SizeStep::Bigger), TextSize::Large);
        assert_eq!(TextSize::Larger.stepped(SizeStep::Bigger), TextSize::Larger);
        assert_eq!(TextSize::Small.stepped(SizeStep::Smaller), TextSize::Small);
    }

    #[test]
    fn a_length_grows_with_the_chosen_size() {
        set(TextSize::Larger);
        assert_eq!(scaled(14.), 18.);
        set(TextSize::Normal);
        assert_eq!(scaled(14.), 14.);
    }
}
