//! The diff screen's file filter: what `f` hides from the file sidebar.

use diffler_core::model::{FileDiff, FileStatus};
use diffler_core::review::Review;
use diffler_core::session::{CommentStatus, Session};

use super::DiffView;
use super::sidebar::sidebar_rows;
use crate::app::App;
use crate::app::toggle_filter::{Toggle, ToggleFilter};
use crate::keymap::Action;
use crate::narrow::Narrow;
use crate::transient::TransientKind;

/// What the reader narrows the file sidebar to. It narrows the file layouts
/// only, since the walkthrough lists the agent's stops.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FileFilter {
    untracked: Narrow,
    viewed: Narrow,
    commented: Narrow,
}

impl ToggleFilter for FileFilter {
    const MENU: TransientKind = TransientKind::FileFilter;
    const ALL: Action = Action::FileFilterAll;
    const TOGGLES: &'static [Toggle<Self>] = &[
        Toggle {
            action: Action::FileFilterUntracked,
            field: |filter| &mut filter.untracked,
            press: Narrow::Hide,
            hiding: "no untracked",
            only: "untracked only",
        },
        Toggle {
            action: Action::FileFilterViewed,
            field: |filter| &mut filter.viewed,
            press: Narrow::Hide,
            hiding: "no viewed",
            only: "viewed only",
        },
        Toggle {
            action: Action::FileFilterCommented,
            field: |filter| &mut filter.commented,
            press: Narrow::Only,
            hiding: "uncommented only",
            only: "commented only",
        },
    ];
}

/// Comments on `path` still waiting on someone, as the sidebar counts them.
pub(crate) fn open_comment_count(
    session: &Session,
    bots: &crate::app::bots::BotFilter,
    path: &str,
) -> usize {
    session
        .comments
        .iter()
        .filter(|c| {
            c.anchor.file == path && c.status != CommentStatus::Resolved && !bots.hides_thread(c)
        })
        .count()
}

impl DiffView {
    /// Land on the first file the filter shows when the selected one is hidden.
    pub(crate) fn select_first_shown(&mut self, review: &Review) {
        let session = review.session_for(&self.source);
        let model = self.model(review);
        let hidden = model
            .files
            .get(self.selected)
            .is_some_and(|file| !self.shows(session, file));
        if !hidden {
            return;
        }
        let order = self.display_order(model, session);
        if let Some(&first) = order.iter().find(|&&index| index != self.selected) {
            self.selected = first;
        }
    }

    pub(crate) fn shows(&self, session: &Session, file: &FileDiff) -> bool {
        let filter = self.filter;
        filter.untracked.keeps(file.status == FileStatus::Untracked)
            && filter
                .viewed
                .keeps(session.is_viewed(&file.path, &file.content_hash()))
            && filter
                .commented
                .keeps(open_comment_count(session, &self.bots, &file.path) > 0)
    }
}

/// The file to land on when the filter hides `selected`: the first one still
/// shown below it in the old order, else the nearest above.
fn nearest_shown(before: &[usize], after: &[usize], selected: usize) -> Option<usize> {
    if after.contains(&selected) {
        return None;
    }
    let at = before.iter().position(|&index| index == selected)?;
    let (above, below) = before.split_at(at);
    below
        .iter()
        .chain(above.iter().rev())
        .find(|index| after.contains(index))
        .copied()
}

impl App {
    pub(crate) fn apply_file_filter_action(&mut self, action: Action, reversed: bool) {
        if let Some(filter) = self.toggled(self.sidebar_filter, action, reversed) {
            self.set_file_filter(filter);
        }
    }

    fn set_file_filter(&mut self, filter: FileFilter) {
        self.sidebar_filter = filter;
        let review = &self.review;
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        let session = review.session_for(&diff.source);
        if diff.lists_stops(session) {
            diff.filter = filter;
            let key = self.key_text(Action::CycleSidebarMode);
            self.info(format!("{key} to see the filtered files"));
            return;
        }
        let before = diff.display_order(diff.model(review), session);
        diff.filter = filter;
        diff.mark_rows_dirty();
        let model = diff.model(review);
        let selected = diff.selected;
        let hides_selected = model
            .files
            .get(selected)
            .is_some_and(|file| !diff.shows(session, file));
        let mut after = diff.display_order(model, session);
        if hides_selected {
            after.retain(|&index| index != selected);
        }
        let rows = sidebar_rows(diff, review);
        diff.reseat_tree_cursor(&rows);
        if let Some(index) = nearest_shown(&before, &after, selected) {
            self.diff_select_file_index(index);
            // the order ignores folds, so the file we land on can sit in a folded group
            if let Some(diff) = self.diff.as_mut() {
                diff.reveal_selected(&self.review);
            }
        }
        self.search_rows_changed();
    }
}
