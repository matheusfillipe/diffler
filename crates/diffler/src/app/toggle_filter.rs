//! What every `f` menu of toggles shares: a "show all" entry, `!` to reverse
//! the next toggle, the marks the which-key panel draws, and the words a
//! header line shows.

use super::App;
use crate::keymap::Action;
use crate::narrow::Narrow;
use crate::transient::{TransientKind, TransientMarks};

pub(crate) struct Toggle<F> {
    pub(crate) action: Action,
    pub(crate) field: fn(&mut F) -> &mut Narrow,
    /// What a plain press sets; a press after `!` sets the reverse.
    pub(crate) press: Narrow,
    /// How a header line names the toggle while it hides what it matches.
    pub(crate) hiding: &'static str,
    /// How a header line names the toggle while it keeps only what it matches.
    pub(crate) only: &'static str,
}

pub(crate) trait ToggleFilter: Copy + Default + PartialEq + 'static {
    const MENU: TransientKind;
    /// The menu entry that turns every toggle off.
    const ALL: Action;
    const TOGGLES: &'static [Toggle<Self>];

    /// Why `self` cannot take `action` in `app` right now; the menu greys it
    /// and pressing it says this.
    fn declines(self, _app: &App, _action: Action) -> Option<&'static str> {
        None
    }

    fn is_all(self) -> bool {
        self == Self::default()
    }

    fn state(mut self, toggle: &Toggle<Self>) -> Narrow {
        *(toggle.field)(&mut self)
    }

    fn describe(self) -> Vec<&'static str> {
        Self::TOGGLES
            .iter()
            .filter_map(|toggle| match self.state(toggle) {
                Narrow::Off => None,
                Narrow::Hide => Some(toggle.hiding),
                Narrow::Only => Some(toggle.only),
            })
            .collect()
    }

    /// The filter after `action`, reversed when `!` came first; `None` when
    /// no entry of this menu runs it.
    fn applied(mut self, action: Action, reversed: bool) -> Option<Self> {
        if action == Self::ALL {
            return Some(Self::default());
        }
        let toggle = Self::TOGGLES
            .iter()
            .find(|toggle| toggle.action == action)?;
        let state = (toggle.field)(&mut self);
        *state = state.pressed(toggle.press.reversed_if(reversed));
        Some(self)
    }
}

/// Whether the menu labels a toggle with its reversed label: an off toggle
/// follows `!`, and a toggle that is on names the way it points.
pub(crate) fn points_reversed(state: Narrow, press: Narrow, reversed: bool) -> bool {
    if state == Narrow::Off {
        reversed
    } else {
        state != press
    }
}

impl App {
    pub(crate) fn toggle_marks<F: ToggleFilter>(
        &self,
        filter: F,
        reversed: bool,
    ) -> TransientMarks {
        let mut marks = TransientMarks {
            on: filter.is_all().then_some(F::ALL).into_iter().collect(),
            ..TransientMarks::default()
        };
        for toggle in F::TOGGLES {
            let state = filter.state(toggle);
            if state != Narrow::Off {
                marks.on.push(toggle.action);
            }
            if points_reversed(state, toggle.press, reversed) {
                marks.reversed.push(toggle.action);
            }
            if filter.declines(self, toggle.action).is_some() {
                marks.unavailable.push(toggle.action);
            }
        }
        marks
    }

    /// `filter` after `action`, or `None` once we told the reader why it cannot apply.
    pub(crate) fn toggled<F: ToggleFilter>(
        &mut self,
        filter: F,
        action: Action,
        reversed: bool,
    ) -> Option<F> {
        if let Some(reason) = filter.declines(self, action) {
            self.info(reason);
            return None;
        }
        filter.applied(action, reversed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transient::Transient;

    fn assert_labels_follow_press<F: ToggleFilter>() {
        let (menu, _) = Transient::build(F::MENU, &crate::config::KeysConfig::default());
        for toggle in F::TOGGLES {
            let (_, entry) = menu
                .flat_entries()
                .find(|(_, entry)| entry.action == toggle.action)
                .expect("the menu lists every toggle");
            let (plain, reversed) = match toggle.press {
                Narrow::Hide => ("Hide", "Show only"),
                _ => ("Show only", "Hide"),
            };
            assert!(entry.label.starts_with(plain), "{}", entry.label);
            assert!(
                entry
                    .reversed_label
                    .is_some_and(|label| label.starts_with(reversed)),
                "{:?}",
                entry.reversed_label
            );
        }
    }

    #[test]
    fn every_toggle_label_names_the_way_its_key_points() {
        assert_labels_follow_press::<super::super::diff::FileFilter>();
        assert_labels_follow_press::<super::super::diff::CommentFilter>();
        assert_labels_follow_press::<super::super::log::LogFilter>();
        assert_labels_follow_press::<super::super::ci::RunFilter>();
    }
}
