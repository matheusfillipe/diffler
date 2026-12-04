//! What every `f` menu of on/off toggles shares: a "show all" entry, the
//! marks the which-key panel draws, and the words a header line shows.

use super::App;
use crate::keymap::Action;
use crate::transient::{TransientKind, TransientMarks};

/// The menu action that flips a toggle, its field, and how a header line
/// names it while it is on.
pub(crate) type Toggle<F> = (Action, fn(&mut F) -> &mut bool, &'static str);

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

    fn active(mut self) -> impl Iterator<Item = (Action, &'static str)> {
        Self::TOGGLES
            .iter()
            .filter_map(move |(action, field, part)| {
                (*field(&mut self)).then_some((*action, *part))
            })
    }

    fn describe(self) -> Vec<&'static str> {
        self.active().map(|(_, part)| part).collect()
    }

    /// The filter after `action`; `None` when no entry of this menu runs it.
    fn applied(mut self, action: Action) -> Option<Self> {
        if action == Self::ALL {
            return Some(Self::default());
        }
        let (_, field, _) = Self::TOGGLES.iter().find(|(entry, ..)| *entry == action)?;
        let flag = field(&mut self);
        *flag = !*flag;
        Some(self)
    }
}

impl App {
    pub(crate) fn toggle_marks<F: ToggleFilter>(&self, filter: F) -> TransientMarks {
        let on = filter
            .is_all()
            .then_some(F::ALL)
            .into_iter()
            .chain(filter.active().map(|(action, _)| action))
            .collect();
        let unavailable = F::TOGGLES
            .iter()
            .map(|(action, ..)| *action)
            .filter(|action| filter.declines(self, *action).is_some())
            .collect();
        TransientMarks { on, unavailable }
    }

    /// `filter` after `action`, or `None` once we told the reader why it cannot apply.
    pub(crate) fn toggled<F: ToggleFilter>(&mut self, filter: F, action: Action) -> Option<F> {
        if let Some(reason) = filter.declines(self, action) {
            self.info(reason);
            return None;
        }
        filter.applied(action)
    }
}
