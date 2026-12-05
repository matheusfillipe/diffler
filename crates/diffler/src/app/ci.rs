//! CI screens: the runs list and the run graph. Job-log handlers live with
//! their screen state in [`super::ci_log`].

use super::toggle_filter::{Toggle, ToggleFilter};
use super::{App, CiRequest, Screen};
use crate::ci::{CiRun, JobStatus};
use crate::keymap::Action;
use crate::narrow::Narrow;
use crate::transient::TransientKind;

/// What the runs screen hides; the status page always lists every run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RunFilter {
    failed: Narrow,
    this_branch: Narrow,
}

impl ToggleFilter for RunFilter {
    const MENU: TransientKind = TransientKind::RunFilter;
    const ALL: Action = Action::RunFilterAll;
    const TOGGLES: &'static [Toggle<Self>] = &[
        Toggle {
            action: Action::RunFilterFailed,
            field: |filter| &mut filter.failed,
            press: Narrow::Only,
            hiding: "no failed",
            only: "failed only",
        },
        Toggle {
            action: Action::RunFilterBranch,
            field: |filter| &mut filter.this_branch,
            press: Narrow::Only,
            hiding: "other branches only",
            only: "this branch only",
        },
    ];

    fn declines(self, app: &App, action: Action) -> Option<&'static str> {
        (action == Action::RunFilterBranch
            && self.this_branch == Narrow::Off
            && app.head.branch.is_none())
        .then_some("check out a branch to list only its runs")
    }
}

impl App {
    /// The runs the runs screen lists; `runs_cursor` indexes into these.
    pub(crate) fn listed_runs(&self) -> Vec<&CiRun> {
        let filter = self.run_filter;
        let branch = self.head.branch.as_deref();
        self.runs
            .iter()
            .filter(|run| filter.failed.keeps(run.status == JobStatus::Failed))
            .filter(|run| {
                filter
                    .this_branch
                    .keeps(Some(run.branch.as_str()) == branch)
            })
            .collect()
    }

    pub(crate) fn apply_run_filter_action(&mut self, action: Action, reversed: bool) {
        let Some(filter) = self.toggled(self.run_filter, action, reversed) else {
            return;
        };
        let selected = self
            .listed_runs()
            .get(self.runs_cursor)
            .map(|run| run.id.clone());
        self.run_filter = filter;
        let listed = self.listed_runs();
        self.runs_cursor = selected
            .and_then(|id| listed.iter().position(|run| run.id == id))
            .unwrap_or(0);
        self.runs_scroll = 0;
        self.search_rows_changed();
    }

    pub(super) fn open_runs(&mut self) {
        if self.ci_remotes.is_empty() {
            self.info("no CI provider detected for this repo");
            return;
        }
        self.runs_cursor = 0;
        self.push_screen(Screen::Runs);
        self.pending_ci = Some(CiRequest::Runs);
    }

    fn open_selected_run(&mut self) {
        if let Some(run) = self.listed_runs().get(self.runs_cursor).copied().cloned() {
            self.open_run(&run);
        }
    }

    pub(super) fn open_run(&mut self, run: &CiRun) {
        let id = run.id.clone();
        self.open_run_remote.clone_from(&run.remote);
        self.open_run = Some(id.clone());
        self.extras = None;
        self.graph = Some(crate::graph::GraphView::new());
        self.push_screen(Screen::Graph);
        self.pending_ci = Some(CiRequest::Detail(id));
    }

    /// Take a runs poll, then resolve the branch's PR once and refresh the
    /// open-PRs group while it is unfolded.
    pub(super) fn on_ci_runs(&mut self, runs: Vec<crate::ci::CiRun>) {
        // a poll that changes the run count shifts every row below the runs,
        // so we re-seat the cursor by identity
        let anchor = self.status_cursor_anchor();
        self.runs = runs;
        self.runs_cursor = self
            .runs_cursor
            .min(self.listed_runs().len().saturating_sub(1));
        self.restore_status_cursor(anchor);
        if !self.pr_checked {
            self.pending_ci = Some(CiRequest::Pr);
        } else if self.status.prs_loaded && !self.is_group_folded(super::status::Group::Prs) {
            self.pending_ci = Some(CiRequest::Prs(crate::ci::PrFilter::default()));
        }
    }

    /// Load a run's detail into the graph, then queue its extras once. The
    /// extras request displaces the detail poll from `pending_ci` only until
    /// the extras arrive.
    pub(super) fn on_run_detail(&mut self, detail: &crate::ci::RunDetail) {
        let model = crate::ci::to_model(detail);
        if let Some(graph) = self.graph.as_mut() {
            graph.set_model(model);
        }
        if self.extras.is_none()
            && self.screen() == Screen::Graph
            && let Some(run) = self.open_run.clone()
        {
            self.pending_ci = Some(CiRequest::Extras(run));
        }
    }

    pub(super) fn queue_ci_poll(&mut self) {
        self.pending_ci = match self.screen() {
            Screen::Status | Screen::Runs => Some(CiRequest::Runs),
            Screen::Graph => self.open_run.clone().map(CiRequest::Detail),
            // stop once the log is complete (a dump provider sends it all at once)
            Screen::CiLog if self.log_done => None,
            // a PR diff re-syncs its forge comments on the same cadence
            Screen::Diff => match self.diff.as_ref().map(|d| &d.source) {
                Some(diffler_core::source::ReviewSource::Pr { number }) => {
                    Some(CiRequest::PrComments(*number))
                }
                _ => None,
            },
            Screen::CiLog => match (self.open_run.clone(), self.open_job.clone()) {
                (Some(run), Some(job)) => Some(CiRequest::Log {
                    run,
                    job,
                    offset: self.log_offset,
                }),
                _ => None,
            },
            Screen::Pr => self
                .pr_page()
                .map(|page| CiRequest::PrConversation(page.number())),
            Screen::Log | Screen::Prs | Screen::File | Screen::Stats | Screen::Worktrees => None,
        };
    }

    pub(super) fn dispatch_runs(&mut self, action: Action) {
        let listed = self.listed_runs().len();
        if let Some(cursor) = super::list_motion(self.runs_cursor, listed, action) {
            self.runs_cursor = cursor;
        } else if action == Action::Open {
            self.open_selected_run();
        }
    }

    /// Search, help, and back go through the shared dispatch.
    pub(super) fn dispatch_graph(&mut self, action: Action) {
        use crate::graph::Dir;
        let Some(graph) = self.graph.as_mut() else {
            return;
        };
        match action {
            Action::MoveDown => graph.move_selection(Dir::Down),
            Action::MoveUp => graph.move_selection(Dir::Up),
            Action::MoveLeft => graph.move_selection(Dir::Left),
            Action::MoveRight => graph.move_selection(Dir::Right),
            Action::GoTop => graph.select_end(true),
            Action::GoBottom => graph.select_end(false),
            Action::ZoomIn => {
                let zoom = graph.zoom().in_();
                graph.set_zoom(zoom);
            }
            Action::ZoomOut => {
                let zoom = graph.zoom().out();
                graph.set_zoom(zoom);
            }
            Action::Open => {
                if let Some(action) = graph.activate() {
                    self.on_graph_action(&action);
                }
            }
            _ => {}
        }
        // folds and zooms move the nodes the search matches point at
        self.search_rows_changed();
    }

    /// Activating a node opens that job's log for a CI run, or jumps to the
    /// code a figure's node resolved to.
    pub(super) fn on_graph_action(&mut self, action: &crate::graph::GraphAction) {
        match action {
            crate::graph::GraphAction::Activated(id) => {
                let showing_figure = self.figure_graph_anchors.is_some();
                let anchor = self
                    .figure_graph_anchors
                    .as_ref()
                    .and_then(|anchors| anchors.get(id))
                    .cloned();
                match anchor {
                    Some((path, line, end)) => self.open_file(&path, Some((line, end)), false),
                    None if !showing_figure => self.open_ci_log(crate::ci::JobId(id.0.clone())),
                    None => {}
                }
            }
            crate::graph::GraphAction::Folded { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::CiRemote;
    use crate::ci::{CiJob, CiRun, JobId, JobStatus, RunDetail, RunId};
    use crate::config::LoadedConfig;
    use crate::test_support::{Fixture, key, standard_fixture};

    fn app() -> (Fixture, App) {
        let fixture = standard_fixture();
        let app = App::new(fixture.review(), LoadedConfig::default());
        (fixture, app)
    }

    fn run(id: &str) -> CiRun {
        CiRun {
            id: RunId(id.to_owned()),
            name: "CI".into(),
            title: String::new(),
            branch: "main".into(),
            commit: "abc".into(),
            author: String::new(),
            created: None,
            status: JobStatus::Running,
            url: None,
            remote: None,
        }
    }

    fn github_remote() -> CiRemote {
        CiRemote {
            name: "origin".into(),
            detected: crate::ci::Detected {
                kind: crate::ci::ProviderKind::GitHub,
                host: None,
            },
            url: None,
        }
    }

    #[test]
    fn the_runs_filter_narrows_the_runs_screen_until_show_all() {
        let (_fixture, mut app) = app();
        let mut failed = run("1");
        failed.status = JobStatus::Failed;
        let mut elsewhere = run("2");
        elsewhere.status = JobStatus::Failed;
        elsewhere.branch = "topic".into();
        app.runs = vec![failed, elsewhere, run("3")];
        app.ci_remotes = vec![github_remote()];
        app.open_runs();
        let listed = |app: &App| -> Vec<String> {
            app.listed_runs()
                .iter()
                .map(|run| run.id.0.clone())
                .collect()
        };
        for c in "fx".chars() {
            app.handle(key(c));
        }
        assert_eq!(listed(&app), ["1", "2"]);
        for c in "fb".chars() {
            app.handle(key(c));
        }
        assert_eq!(
            listed(&app),
            ["1"],
            "only the checked-out branch's failed run"
        );
        for c in "fa".chars() {
            app.handle(key(c));
        }
        assert_eq!(listed(&app).len(), 3);
    }

    #[test]
    fn open_runs_pushes_the_runs_screen_and_queues_a_poll() {
        let (_fixture, mut app) = app();
        app.ci_remotes = vec![github_remote()];
        app.open_runs();
        assert_eq!(app.screen(), Screen::Runs);
        assert_eq!(app.runs_selected(), 0);
        assert!(matches!(app.pending_ci, Some(CiRequest::Runs)));
    }

    #[test]
    fn open_selected_run_opens_the_graph_and_queues_its_detail() {
        let (_fixture, mut app) = app();
        app.runs = vec![run("42")];
        app.open_selected_run();
        assert_eq!(app.screen(), Screen::Graph);
        assert!(app.graph.is_some());
        match app.pending_ci {
            Some(CiRequest::Detail(RunId(ref id))) => assert_eq!(id, "42"),
            other => panic!("expected a detail poll, got {other:?}"),
        }
    }

    #[test]
    fn open_selected_run_with_no_run_at_the_cursor_is_a_noop() {
        let (_fixture, mut app) = app();
        app.open_selected_run();
        assert_eq!(app.screen(), Screen::Status, "no run: nothing pushed");
        assert!(app.graph.is_none());
        assert!(app.pending_ci.is_none());
    }

    #[test]
    fn on_ci_runs_replaces_the_list_clamps_the_cursor_and_checks_the_pr_once() {
        let (_fixture, mut app) = app();
        app.runs_cursor = 5;
        app.on_ci_runs(vec![run("1"), run("2")]);
        assert_eq!(app.runs.len(), 2);
        assert_eq!(app.runs_selected(), 1, "cursor clamps to the last row");
        assert!(
            matches!(app.pending_ci, Some(CiRequest::Pr)),
            "an unresolved PR queues a check"
        );

        app.pending_ci = None;
        app.pr_checked = true;
        app.on_ci_runs(vec![run("1")]);
        assert!(
            app.pending_ci.is_none(),
            "the PR is already checked for this branch: no re-queue"
        );
    }

    #[test]
    fn queue_ci_poll_on_status_and_runs_polls_the_runs_list() {
        let (_fixture, mut app) = app();
        app.queue_ci_poll();
        assert!(matches!(app.pending_ci, Some(CiRequest::Runs)));

        app.push_screen(Screen::Runs);
        app.pending_ci = None;
        app.queue_ci_poll();
        assert!(matches!(app.pending_ci, Some(CiRequest::Runs)));
    }

    #[test]
    fn queue_ci_poll_on_the_graph_polls_the_open_runs_detail() {
        let (_fixture, mut app) = app();
        app.open_run = Some(RunId("7".into()));
        app.push_screen(Screen::Graph);
        app.queue_ci_poll();
        match app.pending_ci {
            Some(CiRequest::Detail(RunId(ref id))) => assert_eq!(id, "7"),
            other => panic!("expected a detail poll, got {other:?}"),
        }
    }

    #[test]
    fn queue_ci_poll_on_ci_log_stops_once_the_log_is_done() {
        let (_fixture, mut app) = app();
        app.open_run = Some(RunId("7".into()));
        app.open_job = Some(JobId("lint".into()));
        app.log_offset = 12;
        app.push_screen(Screen::CiLog);

        app.log_done = true;
        app.queue_ci_poll();
        assert!(app.pending_ci.is_none(), "a finished log stops polling");

        app.log_done = false;
        app.queue_ci_poll();
        match app.pending_ci {
            Some(CiRequest::Log {
                ref run,
                ref job,
                offset,
            }) => {
                assert_eq!(run.0, "7");
                assert_eq!(job.0, "lint");
                assert_eq!(offset, 12);
            }
            other => panic!("expected a log poll, got {other:?}"),
        }
    }

    #[test]
    fn queue_ci_poll_on_a_pr_diff_polls_its_comments_but_not_a_working_tree_diff() {
        let fixture = standard_fixture();
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    43\n}\n");
        fixture.stage("src/lib.rs");
        fixture.commit_all("bump");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(3, &base, &head);
        app.pending_ci = None;
        app.queue_ci_poll();
        assert!(matches!(app.pending_ci, Some(CiRequest::PrComments(3))));

        // the commit above left the tree clean, and a clean tree has no review
        // to open
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    44\n}\n");
        app.review.refresh().expect("refresh");
        app.open_working_tree_diff(None);
        app.pending_ci = None;
        app.queue_ci_poll();
        assert!(app.pending_ci.is_none(), "no forge comments to re-sync");
    }

    #[test]
    fn dispatch_runs_moves_the_cursor_and_opens_the_graph_on_enter() {
        let (_fixture, mut app) = app();
        app.runs = vec![run("1"), run("2"), run("3")];
        app.dispatch_runs(Action::GoBottom);
        assert_eq!(app.runs_selected(), 2);
        app.dispatch_runs(Action::MoveUp);
        assert_eq!(app.runs_selected(), 1);
        app.dispatch_runs(Action::GoTop);
        assert_eq!(app.runs_selected(), 0);
        app.dispatch_runs(Action::Open);
        assert_eq!(app.screen(), Screen::Graph);
    }

    fn graph_app() -> (Fixture, App) {
        let (fixture, mut app) = app();
        app.open_run = Some(RunId("7".into()));
        app.push_screen(Screen::Graph);
        let detail = RunDetail {
            run: run("7"),
            jobs: vec![CiJob {
                id: JobId("lint".into()),
                name: "lint".into(),
                status: JobStatus::Ok,
                duration_secs: None,
                needs: vec![],
                legs: vec![],
            }],
        };
        let mut graph = crate::graph::GraphView::new();
        graph.set_model(crate::ci::to_model(&detail));
        app.graph = Some(graph);
        (fixture, app)
    }

    #[test]
    fn dispatch_graph_moves_the_selection_and_zooms() {
        let (_fixture, mut app) = graph_app();
        app.dispatch_graph(Action::GoBottom);
        assert!(app.graph.as_ref().unwrap().selected().is_some());

        let before = app.graph.as_ref().unwrap().zoom();
        app.dispatch_graph(Action::ZoomOut);
        assert_ne!(app.graph.as_ref().unwrap().zoom(), before);
    }

    #[test]
    fn dispatch_graph_open_activates_the_selected_node() {
        let (_fixture, mut app) = graph_app();
        app.dispatch_graph(Action::GoBottom);
        app.dispatch_graph(Action::Open);
        assert_eq!(app.screen(), Screen::CiLog);
        assert_eq!(app.open_job_name().as_deref(), Some("lint"));
    }

    /// Two jobs wired by a `needs` edge, so movement and search have somewhere
    /// to go.
    fn pipeline_app() -> (Fixture, App) {
        let (fixture, mut app) = app();
        app.open_run = Some(RunId("7".into()));
        app.push_screen(Screen::Graph);
        let detail = RunDetail {
            run: run("7"),
            jobs: vec![
                CiJob {
                    id: JobId("build".into()),
                    name: "build".into(),
                    status: JobStatus::Ok,
                    duration_secs: None,
                    needs: vec![],
                    legs: vec![],
                },
                CiJob {
                    id: JobId("deploy".into()),
                    name: "deploy".into(),
                    status: JobStatus::Ok,
                    duration_secs: None,
                    needs: vec![JobId("build".into())],
                    legs: vec![],
                },
            ],
        };
        let mut graph = crate::graph::GraphView::new();
        graph.set_model(crate::ci::to_model(&detail));
        app.graph = Some(graph);
        (fixture, app)
    }

    fn graph_selection(app: &App) -> Option<String> {
        app.graph
            .as_ref()
            .and_then(crate::graph::GraphView::selected)
            .map(|id| id.0.clone())
    }

    fn press(app: &mut App, code: crossterm::event::KeyCode) {
        app.handle(crate::event::AppEvent::Key(
            crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE),
        ));
    }

    #[test]
    fn graph_movement_routes_through_the_keymap() {
        use crossterm::event::KeyCode::Char;
        let (_fixture, mut app) = pipeline_app();
        assert_eq!(graph_selection(&app).as_deref(), Some("build"));
        press(&mut app, Char('l'));
        assert_eq!(
            graph_selection(&app).as_deref(),
            Some("deploy"),
            "l moves right"
        );
        press(&mut app, Char('h'));
        assert_eq!(
            graph_selection(&app).as_deref(),
            Some("build"),
            "h moves back"
        );
        press(&mut app, Char('n'));
        assert_eq!(
            graph_selection(&app).as_deref(),
            Some("deploy"),
            "n follows the edge when no search is up"
        );
    }

    #[test]
    fn slash_search_finds_a_graph_node_and_esc_clears_before_leaving() {
        use crossterm::event::KeyCode::{Char, Enter, Esc};
        let (_fixture, mut app) = pipeline_app();
        press(&mut app, Char('/'));
        press(&mut app, Char('d'));
        press(&mut app, Char('e'));
        press(&mut app, Enter);
        assert_eq!(
            graph_selection(&app).as_deref(),
            Some("deploy"),
            "search lands on the matching node"
        );
        assert_eq!(
            app.search.as_ref().map(crate::search::Search::count),
            Some((1, 1))
        );

        press(&mut app, Esc);
        assert!(app.search.is_none(), "Esc clears the search");
        assert_eq!(app.screen(), Screen::Graph);
        press(&mut app, Char('q'));
        assert_ne!(app.screen(), Screen::Graph, "q leaves");
    }

    #[test]
    fn on_graph_action_folded_is_a_noop() {
        let (_fixture, mut app) = app();
        app.on_graph_action(&crate::graph::GraphAction::Folded {
            group: "matrix".into(),
            collapsed: true,
        });
        assert!(app.pending_editor.is_none());
        assert_eq!(app.screen(), Screen::Status);
    }

    #[test]
    fn losing_focus_slows_the_ci_poll_and_regaining_it_catches_up() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let poll_seconds = app.config.ci.poll_seconds.max(1);
        let ticks_for = |app: &mut App, seconds: u64| {
            // drive ticks up to one full focused period and count the polls
            let mut polls = 0;
            for _ in 0..(seconds * 4) {
                app.pending_ci = None;
                app.handle(crate::event::AppEvent::Tick);
                if app.pending_ci.is_some() {
                    polls += 1;
                }
            }
            polls
        };
        let focused = ticks_for(&mut app, poll_seconds);
        app.handle(crate::event::AppEvent::Focus(false));
        app.pending_ci = None;
        let unfocused = ticks_for(&mut app, poll_seconds);
        assert!(focused > 0, "a focused terminal polls");
        assert_eq!(unfocused, 0, "an unfocused one goes quiet");

        app.pending_ci = None;
        app.handle(crate::event::AppEvent::Focus(true));
        assert!(
            app.pending_ci.is_some(),
            "regaining focus polls at once rather than waiting out the period"
        );
    }
}
