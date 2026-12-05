//! Log screen state and handlers: commits with their branch graph, `<cr>`
//! opens the commit's diff in the diff view.

use diffler_core::loggraph::{self, Cell};
use diffler_core::vcs::{LogEntry, VcsError};

use super::file::{FileHistory, HistoryNext, HistoryRequest};
use super::rowsel::{RowSelect, RowText};
use super::toggle_filter::{Toggle, ToggleFilter};
use super::{App, Screen};
use crate::keymap::Action;
use crate::narrow::Narrow;
use crate::transient::TransientKind;

/// What the log hides; it lasts the session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LogFilter {
    mine: Narrow,
    merges: Narrow,
}

impl ToggleFilter for LogFilter {
    const MENU: TransientKind = TransientKind::LogFilter;
    const ALL: Action = Action::LogFilterAll;
    const TOGGLES: &'static [Toggle<Self>] = &[
        Toggle {
            action: Action::LogFilterMine,
            field: |filter| &mut filter.mine,
            press: Narrow::Only,
            hiding: "not mine",
            only: "mine only",
        },
        Toggle {
            action: Action::LogFilterMerges,
            field: |filter| &mut filter.merges,
            press: Narrow::Hide,
            hiding: "no merges",
            only: "merges only",
        },
    ];

    /// A file's history keeps every version, since its rows follow the file's renames.
    fn declines(self, app: &App, _action: Action) -> Option<&'static str> {
        app.log
            .as_ref()
            .is_some_and(|log| log.file.is_some())
            .then_some("open the commit log to filter commits")
    }
}

/// How much history one log screen loads (neogit's default max-count).
pub(super) const LOG_LIMIT: usize = 256;

struct LogHistory {
    entries: Vec<LogEntry>,
    graph: Vec<Vec<Cell>>,
    head: Option<String>,
    remotes: Vec<String>,
}

pub struct LogView {
    pub entries: Vec<LogEntry>,
    /// The graph cells beside each entry.
    pub graph: Vec<Vec<Cell>>,
    /// HEAD's full oid, the commit the graph marks as checked out.
    pub head: Option<String>,
    /// Whether the log walks every branch or only HEAD's history.
    pub all_branches: bool,
    /// Remote names, so a ref like `origin/main` reads as a remote branch.
    pub remotes: Vec<String>,
    pub cursor: usize,
    /// First visible entry; the renderer keeps the cursor in view.
    pub scroll: usize,
    /// Row where `V` started; `Some` means range selection is active.
    pub visual_anchor: Option<usize>,
    /// Body height of the last render, drives half-page motions.
    pub(crate) viewport: u16,
    /// Entry-area rect of the last render, for mapping mouse clicks to rows.
    pub(crate) body: ratatui::layout::Rect,
    /// Set when the log lists one file's versions, one per entry.
    pub file: Option<FileHistory>,
}

impl LogView {
    fn new(history: LogHistory, all_branches: bool, file: Option<FileHistory>) -> Self {
        Self {
            graph: history.graph,
            entries: history.entries,
            head: history.head,
            all_branches,
            remotes: history.remotes,
            cursor: 0,
            scroll: 0,
            visual_anchor: None,
            viewport: 0,
            body: ratatui::layout::Rect::default(),
            file,
        }
    }
}

/// The versions as a single line of descent, since a version's parent is
/// rarely the next version.
fn version_chain(file: &FileHistory) -> Vec<LogEntry> {
    let entries: Vec<&LogEntry> = file.versions.iter().map(|version| &version.entry).collect();
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| LogEntry {
            parents: entries
                .get(index + 1)
                .map(|older| vec![older.oid.clone()])
                .unwrap_or_default(),
            ..(*entry).clone()
        })
        .collect()
}

impl RowSelect for LogView {
    fn cursor(&self) -> usize {
        self.cursor
    }

    fn anchor(&self) -> Option<usize> {
        self.visual_anchor
    }

    fn set_anchor(&mut self, anchor: Option<usize>) {
        self.visual_anchor = anchor;
    }
}

impl RowText for LogView {
    fn row_count(&self) -> usize {
        self.entries.len()
    }

    fn row_text(&self, row: usize) -> String {
        self.entries
            .get(row)
            .map(|entry| format!("{} {}", entry.short_id(), entry.subject))
            .unwrap_or_default()
    }
}

impl App {
    fn load_log(&self, all_branches: bool) -> Result<LogHistory, VcsError> {
        let entries = self.review.vcs.log(LOG_LIMIT, all_branches)?;
        let head = self.review.vcs.resolve("HEAD").ok();
        Ok(self.filtered(LogHistory {
            graph: loggraph::layout(&entries, head.as_deref()),
            entries,
            head,
            remotes: self.review.vcs.remotes().unwrap_or_default(),
        }))
    }

    /// We drop the graph while the filter narrows the log, since its lanes
    /// join commits the filter hides.
    fn filtered(&self, mut history: LogHistory) -> LogHistory {
        let filter = self.log_filter;
        if filter.is_all() {
            return history;
        }
        let me = (filter.mine != Narrow::Off)
            .then(|| self.user_name())
            .flatten();
        history.entries.retain(|entry| {
            filter.merges.keeps(entry.parents.len() > 1)
                && filter.mine.keeps(me == Some(entry.author.as_str()))
        });
        history.graph = Vec::new();
        history
    }

    /// We keep the author name once we found it, since jj spawns a process to answer it.
    fn user_name(&self) -> Option<&str> {
        if self.user_name.get().is_none()
            && let Some(name) = self.review.vcs.user_name()
        {
            let _ = self.user_name.set(name);
        }
        self.user_name.get().map(String::as_str)
    }

    pub(crate) fn apply_log_filter_action(&mut self, action: Action, reversed: bool) {
        let Some(filter) = self.toggled(self.log_filter, action, reversed) else {
            return;
        };
        if filter.mine != Narrow::Off && self.user_name().is_none() {
            self.info("set user.name to filter by your commits");
            return;
        }
        let selected = self
            .log
            .as_ref()
            .and_then(|log| log.entries.get(log.cursor))
            .map(|entry| entry.oid.clone());
        self.log_filter = filter;
        self.refresh_log();
        if let Some(log) = self.log.as_mut() {
            if let Some(at) = selected.and_then(|oid| log.entries.iter().position(|e| e.oid == oid))
            {
                log.cursor = at;
            }
            log.scroll = 0;
        }
        self.search_rows_changed();
    }

    pub(crate) fn open_log(&mut self, all_branches: bool) {
        match self.load_log(all_branches) {
            Ok(history) => {
                self.log = Some(LogView::new(history, all_branches, None));
                self.push_screen(Screen::Log);
            }
            Err(err) => self.error(err.to_string()),
        }
    }

    /// The log screen listing one file's versions. A log reached back through
    /// file views takes it, so `q` from there still walks back the way it came.
    pub(crate) fn show_file_history(&mut self, file: FileHistory) {
        if self.raise_screen(Screen::Log) && self.refresh_file_history(file.clone()) {
            return;
        }
        let history = self.version_log(&file);
        self.search = None;
        self.log = Some(LogView::new(history, false, Some(file)));
    }

    /// Swap new versions into an open history of the same file, keeping the
    /// cursor; false when the log lists something else.
    pub(super) fn refresh_file_history(&mut self, file: FileHistory) -> bool {
        let listed = self
            .log
            .as_ref()
            .and_then(|log| log.file.as_ref())
            .is_some_and(|open| open.path == file.path);
        if !listed {
            return false;
        }
        let history = self.version_log(&file);
        if let Some(log) = self.log.as_mut() {
            log.graph = history.graph;
            log.entries = history.entries;
            log.head = history.head;
            log.cursor = log.cursor.min(log.entries.len().saturating_sub(1));
            log.visual_anchor = None;
            log.file = Some(file);
        }
        true
    }

    fn version_log(&self, file: &FileHistory) -> LogHistory {
        let head = self.review.vcs.resolve("HEAD").ok();
        LogHistory {
            graph: loggraph::layout(&version_chain(file), head.as_deref()),
            entries: file.versions.iter().map(|v| v.entry.clone()).collect(),
            head,
            remotes: self.review.vcs.remotes().unwrap_or_default(),
        }
    }

    /// Reload entries after a repo change, keeping the cursor in bounds.
    pub(super) fn refresh_log(&mut self) {
        if let Some(path) = self
            .log
            .as_ref()
            .and_then(|log| log.file.as_ref())
            .map(|file| file.path.clone())
        {
            // we keep the token here, so a refresh never drops a step in flight
            if self.pending_history.is_none() {
                self.pending_history = Some(HistoryRequest {
                    path,
                    then: HistoryNext::Refresh,
                    token: self.history_token,
                });
            }
            return;
        }
        let Some(all_branches) = self.log.as_ref().map(|log| log.all_branches) else {
            return;
        };
        let loaded = self.load_log(all_branches);
        let Some(log) = self.log.as_mut() else {
            return;
        };
        match loaded {
            Ok(history) => {
                log.graph = history.graph;
                log.entries = history.entries;
                log.head = history.head;
                log.remotes = history.remotes;
                log.cursor = log.cursor.min(log.entries.len().saturating_sub(1));
                // anchors are row indices; new history would dangle them
                log.visual_anchor = None;
            }
            Err(err) => {
                let text = err.to_string();
                self.error(text);
            }
        }
    }

    pub(super) fn dispatch_log(&mut self, action: Action) {
        if action == Action::Open {
            self.open_log_selection();
            return;
        }
        let half = self.log_page(false);
        let full = self.log_page(true);
        let Some(log) = self.log.as_mut() else {
            return;
        };
        let last = log.entries.len().saturating_sub(1);
        match action {
            Action::MoveDown => log.cursor = (log.cursor + 1).min(last),
            Action::MoveUp => log.cursor = log.cursor.saturating_sub(1),
            Action::GoTop => log.cursor = 0,
            Action::GoBottom => log.cursor = last,
            Action::HalfPageDown => log.cursor = (log.cursor + half).min(last),
            Action::HalfPageUp => log.cursor = log.cursor.saturating_sub(half),
            Action::FullPageDown => log.cursor = (log.cursor + full).min(last),
            Action::FullPageUp => log.cursor = log.cursor.saturating_sub(full),
            Action::NextSection | Action::PrevSection => {
                let forward = action == Action::NextSection;
                if let Some(index) =
                    super::step_to(&log.entries, log.cursor, forward, |e| !e.refs.is_empty())
                {
                    log.cursor = index;
                }
            }
            // V toggles a range selection anchored at the cursor commit
            Action::VisualSelect => log.toggle_visual(),
            Action::Yank | Action::CopyFileFeedback | Action::CopyAllFeedback => {
                self.yank_rows("yanked commits");
            }
            other => {
                self.info(format!("{} does nothing on this screen", other.name()));
            }
        }
    }

    /// `<cr>` in the log: with a selection, open the combined diff of the
    /// selected commit range (rows are newest-first, so the span's high index
    /// is the oldest commit); otherwise open the single commit under the
    /// cursor.
    fn open_log_selection(&mut self) {
        let Some(log) = self.log.as_ref() else {
            return;
        };
        let version_path = log
            .file
            .as_ref()
            .and_then(|file| file.versions.get(log.cursor))
            .map(|version| version.path.clone());
        self.open_log_rows();
        if let Some(path) = version_path
            && self.screen() == Screen::Diff
            && let Some(diff) = self.diff.as_mut()
        {
            diff.select_path(&self.review, &path);
        }
    }

    fn open_log_rows(&mut self) {
        let Some(log) = self.log.as_ref() else {
            return;
        };
        if let Some((top, bottom)) = log.selection() {
            let (Some(newest), Some(oldest)) = (log.entries.get(top), log.entries.get(bottom))
            else {
                return;
            };
            let (oldest, newest) = (oldest.oid.clone(), newest.oid.clone());
            self.open_range_diff(&oldest, &newest);
        } else {
            let Some(oid) = log.entries.get(log.cursor).map(|entry| entry.oid.clone()) else {
                return;
            };
            self.open_commit_diff(&oid);
        }
    }

    pub(super) fn log_mouse(&mut self, gesture: super::MouseGesture) {
        use super::MouseGesture;
        match gesture {
            MouseGesture::Scroll { down, .. } => {
                let delta = if down { 3 } else { -3 };
                if let Some(log) = self.log.as_mut() {
                    let last = log.entries.len().saturating_sub(1);
                    log.cursor = log.cursor.saturating_add_signed(delta).min(last);
                }
            }
            MouseGesture::Press { col, row } | MouseGesture::Select { col, row } => {
                if let Some(index) = self.log_row_at(col, row)
                    && let Some(log) = self.log.as_mut()
                {
                    log.cursor = index;
                    log.visual_anchor = None;
                }
            }
            // double-click opens the commit's diff, like `<cr>`
            MouseGesture::DoublePress { col, row } => {
                if let Some(index) = self.log_row_at(col, row) {
                    if let Some(log) = self.log.as_mut() {
                        log.cursor = index;
                    }
                    self.open_log_selection();
                }
            }
            // drag grows the range selection from the press row
            MouseGesture::Drag { col, row } => {
                if let Some(index) = self.log_row_at(col, row)
                    && let Some(log) = self.log.as_mut()
                {
                    if log.visual_anchor.is_none() {
                        log.visual_anchor = Some(log.cursor);
                    }
                    log.cursor = index;
                }
            }
        }
    }

    fn log_row_at(&self, col: u16, row: u16) -> Option<usize> {
        let log = self.log.as_ref()?;
        let index = super::hit_index(log.body, log.scroll, col, row)?;
        (index < log.entries.len()).then_some(index)
    }

    fn log_page(&self, full: bool) -> usize {
        super::page_step(self.log.as_ref().map_or(0, |l| l.viewport), full)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::rowsel::RowSelect;
    use diffler_core::source::ReviewSource;

    use super::super::Screen;
    use crate::app::App;
    use crate::config::LoadedConfig;
    use crate::test_support::{Fixture, ctrl_key, key, standard_fixture};

    /// Three commits and a second branch ref on HEAD, so log rows carry
    /// subjects and decorations.
    fn log_fixture() -> Fixture {
        let fixture = standard_fixture();
        fixture.write("notes.txt", "alpha\nbeta\n");
        fixture.commit_all("add beta note");
        fixture.write(
            "src/util.rs",
            "pub fn twice(x: u32) -> u32 {\n    x * 2\n}\n",
        );
        fixture.commit_all("add util module");
        fixture.branch("feat/topic");
        fixture
    }

    fn open_log(fixture: &Fixture) -> App {
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.handle(key('l'));
        app.handle(key('l'));
        app
    }

    #[test]
    fn the_log_filter_drops_merges_and_keeps_only_my_commits() {
        let fixture = log_fixture();
        let head = fixture.repo.head().unwrap().peel_to_commit().unwrap();
        let parent = head.parent(0).unwrap();
        let time = git2::Time::new(1_700_000_100, 0);
        let other = git2::Signature::new("someone", "someone@example.com", &time).unwrap();
        fixture
            .repo
            .commit(
                Some("HEAD"),
                &other,
                &other,
                "merge the topic",
                &head.tree().unwrap(),
                &[&head, &parent],
            )
            .unwrap();
        let mut app = open_log(&fixture);
        let subjects = |app: &App| -> Vec<String> {
            let log = app.log.as_ref().unwrap();
            log.entries
                .iter()
                .map(|entry| entry.subject.clone())
                .collect()
        };
        assert_eq!(subjects(&app).len(), 4);
        app.handle(key('f'));
        app.handle(key('M'));
        assert!(!subjects(&app).contains(&"merge the topic".to_owned()));
        assert_eq!(subjects(&app).len(), 3);
        assert!(
            app.log.as_ref().unwrap().graph.is_empty(),
            "no lanes while filtered"
        );
        app.handle(key('f'));
        app.handle(key('M'));
        app.handle(key('f'));
        app.handle(key('m'));
        assert_eq!(subjects(&app).len(), 3, "someone else's merge is not mine");
        app.handle(key('f'));
        app.handle(key('a'));
        assert_eq!(subjects(&app).len(), 4);
        assert!(!app.log.as_ref().unwrap().graph.is_empty());
        for c in "f!m".chars() {
            app.handle(key(c));
        }
        assert_eq!(
            subjects(&app),
            ["merge the topic"],
            "f!m keeps what is not mine"
        );
        for c in "f!mf!M".chars() {
            app.handle(key(c));
        }
        assert_eq!(subjects(&app), ["merge the topic"], "f!M keeps only merges");
    }

    #[test]
    fn ll_opens_the_log_with_entries_newest_first() {
        let fixture = log_fixture();
        let app = open_log(&fixture);
        assert_eq!(app.screen(), Screen::Log);
        let log = app.log.as_ref().expect("log view");
        assert_eq!(log.entries.len(), 3);
        assert_eq!(log.entries[0].subject, "add util module");
        assert!(
            log.entries[0].refs.iter().any(|r| r == "feat/topic"),
            "HEAD decorations include the branch ref: {:?}",
            log.entries[0].refs
        );
        assert_eq!(log.cursor, 0);
    }

    #[test]
    fn cursor_moves_and_clamps_in_the_log() {
        let fixture = log_fixture();
        let mut app = open_log(&fixture);
        app.handle(key('k'));
        assert_eq!(app.log.as_ref().unwrap().cursor, 0);
        for _ in 0..10 {
            app.handle(key('j'));
        }
        assert_eq!(app.log.as_ref().unwrap().cursor, 2);
        app.handle(key('g'));
        app.handle(key('g'));
        assert_eq!(app.log.as_ref().unwrap().cursor, 0);
        app.handle(key('G'));
        assert_eq!(app.log.as_ref().unwrap().cursor, 2);
    }

    #[test]
    fn half_page_motions_move_the_log_cursor_by_the_viewport() {
        let fixture = standard_fixture();
        for index in 0..12 {
            fixture.write("notes.txt", &format!("rev {index}\n"));
            fixture.commit_all(&format!("commit number {index}"));
        }
        let mut app = open_log(&fixture);
        app.log.as_mut().unwrap().viewport = 10;
        app.handle(ctrl_key('d'));
        assert_eq!(app.log.as_ref().unwrap().cursor, 5);
        app.handle(ctrl_key('d'));
        app.handle(ctrl_key('d'));
        assert_eq!(app.log.as_ref().unwrap().cursor, 12, "clamps at the end");
        app.handle(ctrl_key('u'));
        assert_eq!(app.log.as_ref().unwrap().cursor, 7);
        app.handle(ctrl_key('u'));
        app.handle(ctrl_key('u'));
        assert_eq!(app.log.as_ref().unwrap().cursor, 0, "clamps at the top");
    }

    #[test]
    fn enter_opens_the_commit_diff_and_back_returns_to_the_log() {
        let fixture = log_fixture();
        let mut app = open_log(&fixture);
        app.handle(key('j'));
        app.handle(key('\n'));
        assert_eq!(app.screen(), Screen::Diff);
        let diff = app.diff.as_ref().expect("diff view");
        let ReviewSource::Commit { oid } = &diff.source else {
            panic!("expected a commit diff");
        };
        let expected = &app.log.as_ref().unwrap().entries[1].oid;
        assert_eq!(oid, expected);

        app.handle(key('q'));
        assert_eq!(app.screen(), Screen::Log);
        assert!(app.diff.is_none());
        app.handle(key('q'));
        assert_eq!(app.screen(), Screen::Status);
    }

    #[test]
    fn visual_select_anchors_and_extends_over_commit_rows() {
        let fixture = log_fixture();
        let mut app = open_log(&fixture);
        app.handle(key('V'));
        let log = app.log.as_ref().expect("log view");
        assert_eq!(log.visual_anchor, Some(0));
        assert_eq!(log.selection(), Some((0, 0)));
        // j extends the selection down to the older commit
        app.handle(key('j'));
        assert_eq!(app.log.as_ref().unwrap().selection(), Some((0, 1)));
        // k brings the cursor back up, collapsing the selection
        app.handle(key('k'));
        assert_eq!(app.log.as_ref().unwrap().selection(), Some((0, 0)));
    }

    #[test]
    fn enter_on_a_two_commit_selection_opens_the_combined_range_diff() {
        let fixture = log_fixture();
        let mut app = open_log(&fixture);
        // select the two newest commits (add util module, add beta note)
        app.handle(key('V'));
        app.handle(key('j'));
        let (newest, oldest) = {
            let log = app.log.as_ref().unwrap();
            (log.entries[0].oid.clone(), log.entries[1].oid.clone())
        };
        app.handle(key('\n'));
        assert_eq!(app.screen(), Screen::Diff);
        let diff = app.diff.as_ref().expect("diff view");
        let ReviewSource::Range {
            oldest: src_oldest,
            newest: src_newest,
        } = &diff.source
        else {
            panic!("expected a range diff, got {:?}", diff.source);
        };
        assert_eq!(src_oldest, &oldest);
        assert_eq!(src_newest, &newest);
        // the combined diff folds both commits' files into one model
        let paths: Vec<&str> = diff
            .model(&app.review)
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        assert!(paths.contains(&"notes.txt"), "{paths:?}");
        assert!(paths.contains(&"src/util.rs"), "{paths:?}");
    }

    #[test]
    fn enter_without_a_selection_opens_the_single_commit_diff() {
        let fixture = log_fixture();
        let mut app = open_log(&fixture);
        app.handle(key('j'));
        app.handle(key('\n'));
        let diff = app.diff.as_ref().expect("diff view");
        assert!(
            matches!(&diff.source, ReviewSource::Commit { .. }),
            "no selection means a single commit diff: {:?}",
            diff.source
        );
    }

    #[test]
    fn escape_cancels_the_log_visual_selection() {
        let fixture = log_fixture();
        let mut app = open_log(&fixture);
        app.handle(key('V'));
        assert!(app.log.as_ref().unwrap().visual_anchor.is_some());
        app.handle(crate::test_support::esc_key());
        assert!(app.log.as_ref().unwrap().visual_anchor.is_none());
        // V twice toggles off as well
        app.handle(key('V'));
        app.handle(key('V'));
        assert!(app.log.as_ref().unwrap().visual_anchor.is_none());
    }
}
