//! One filter toggle's state: off, hiding what it matches, or keeping only that.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Narrow {
    #[default]
    Off,
    Hide,
    Only,
}

impl Narrow {
    /// Whether a list keeps an item, given whether this toggle's test matches it.
    #[must_use]
    pub fn keeps(self, matches: bool) -> bool {
        match self {
            Self::Off => true,
            Self::Hide => !matches,
            Self::Only => matches,
        }
    }

    #[must_use]
    pub fn reversed_if(self, reverse: bool) -> Self {
        match (reverse, self) {
            (false, _) | (_, Self::Off) => self,
            (true, Self::Hide) => Self::Only,
            (true, Self::Only) => Self::Hide,
        }
    }

    /// The state after a press that sets `to`. A press on a toggle that is
    /// on turns it off, whichever way it points.
    #[must_use]
    pub fn pressed(self, to: Self) -> Self {
        if self == Self::Off { to } else { Self::Off }
    }
}

#[cfg(test)]
mod tests {
    use super::Narrow;

    #[test]
    fn a_press_sets_its_state_and_a_second_press_clears_it() {
        assert_eq!(Narrow::Off.pressed(Narrow::Hide), Narrow::Hide);
        assert_eq!(Narrow::Hide.pressed(Narrow::Hide), Narrow::Off);
        assert_eq!(Narrow::Only.pressed(Narrow::Hide), Narrow::Off);
        assert!(Narrow::Hide.keeps(false) && !Narrow::Hide.keeps(true));
        assert!(Narrow::Only.keeps(true) && !Narrow::Only.keeps(false));
    }
}
