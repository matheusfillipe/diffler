//! Key bindings: neogit-style defaults per screen, overridable from
//! `[keys.*]` config sections, with multi-key sequence resolution.

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::{Chord, KeyPress, KeysConfig, parse_chord, single_press};
use crate::transient::TransientKind;

/// One line per action: the variant, its config name and the wording the
/// help popup and the command palette show.
macro_rules! actions {
    ($($(#[$meta:meta])* $variant:ident => $name:literal, $label:literal;)*) => {
        /// Everything a key can do. Defined as the full superset so config action
        /// names stay stable across screens.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Action {
            $($(#[$meta])* $variant,)*
        }

        impl Action {
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            pub fn label(self) -> &'static str {
                match self {
                    $(Self::$variant => $label,)*
                }
            }

            pub(crate) const ALL: [Self; [$(stringify!($variant)),*].len()] =
                [$(Self::$variant,)*];

            fn from_name(name: &str) -> Option<Self> {
                Self::ALL.into_iter().find(|a| a.name() == name)
            }
        }
    };
}

actions! {
    MoveDown => "move_down", "move down";
    MoveUp => "move_up", "move up";
    MoveLeft => "move_left", "move left";
    MoveRight => "move_right", "move right";
    GoTop => "go_top", "go to top";
    GoBottom => "go_bottom", "go to bottom";
    ZoomIn => "zoom_in", "zoom the graph in";
    ZoomOut => "zoom_out", "zoom the graph out";
    NextSection => "next_section", "jump to the next section";
    PrevSection => "prev_section", "jump to the previous section";
    NextFile => "next_file", "go to the next file";
    PrevFile => "prev_file", "go to the previous file";
    NextUnviewed => "next_unviewed", "jump to the next unviewed file";
    UnviewAll => "unview_all", "mark every file unviewed";
    CycleSidebarMode => "cycle_sidebar_mode", "change how the file list is grouped";
    ToggleFold => "toggle_fold", "fold or unfold the item under the cursor";
    OpenAllFolds => "open_all_folds", "unfold every hunk in this file, or every folder in the file tree";
    FoldAll => "fold_all", "fold every hunk in this file, or every folder in the file tree";
    FoldMore => "fold_more", "fold the file tree one folder level more";
    FoldLess => "fold_less", "unfold the file tree one folder level more";
    ToggleSideBySide => "toggle_side_by_side", "switch between unified and side-by-side diff";
    Stage => "stage", "stage file, hunk or lines";
    Unstage => "unstage", "unstage file, hunk or lines";
    StageAll => "stage_all", "stage everything";
    UnstageAll => "unstage_all", "unstage everything";
    Discard => "discard", "discard the changes under the cursor";
    Refresh => "refresh", "reload";
    Open => "open", "open the item under the cursor";
    OpenReviewDiff => "open_review_diff", "review all uncommitted changes";
    OpenPrDiff => "open_pr_diff", "open the pull request's diff";
    DiffBase => "diff_base", "review everything since the base branch";
    DiffLastCommit => "diff_last_commit", "review the last commit plus uncommitted work";
    DiffBranch => "diff_branch", "review everything since a branch you pick";
    DiffCommit => "diff_commit", "review everything since a commit you pick";
    DiffWorkingTree => "diff_working_tree", "review only the uncommitted changes";
    OpenRuns => "open_runs", "see CI runs";
    OpenPrs => "open_prs", "list open pull requests";
    PrFilterAll => "pr_filter_all", "show every open pull request";
    PrFilterReview => "pr_filter_review", "show pull requests asking for your review";
    PrFilterMine => "pr_filter_mine", "show your own pull requests";
    PrFilterInvolves => "pr_filter_involves", "show pull requests involving you";
    PrFilterNoDrafts => "pr_filter_no_drafts", "hide or show draft pull requests";
    PrFilterPassing => "pr_filter_passing", "show only pull requests with passing checks, or all";
    PrFilterLabel => "pr_filter_label", "filter pull requests by a label";
    PrFilterAuthor => "pr_filter_author", "filter pull requests by an author";
    PrFilterSearch => "pr_filter_search", "search pull requests with a GitHub query";
    FileFilterAll => "file_filter_all", "show every file in the sidebar";
    FileFilterUntracked => "file_filter_untracked", "hide or show untracked files";
    FileFilterViewed => "file_filter_viewed", "hide or show files marked viewed";
    FileFilterCommented => "file_filter_commented", "show only files with open comments, or all";
    CommentFilterAll => "comment_filter_all", "show every comment, bots and resolved ones too";
    CommentFilterResolved => "comment_filter_resolved", "hide or show resolved comments";
    LogFilterAll => "log_filter_all", "show every commit in the log";
    LogFilterMine => "log_filter_mine", "show only your commits, or all";
    LogFilterMerges => "log_filter_merges", "hide or show merge commits";
    RunFilterAll => "run_filter_all", "show every CI run";
    RunFilterFailed => "run_filter_failed", "show only failed runs, or all";
    RunFilterBranch => "run_filter_branch", "show only this branch's runs, or all";
    FilterReverse => "filter_reverse", "reverse the next filter key: hide what it shows only, or show only what it hides";
    CreatePr => "create_pr", "open a pull request for this branch";
    CommentsOverview => "comments_overview", "show or hide the comment list";
    OpenStats => "open_stats", "see lines of code per language";
    /// Open what the last failed git command printed.
    CommandOutput => "command_output", "see the last failed git output";
    CycleSort => "cycle_sort", "sort by another column";
    SubmitReview => "submit_review", "post your pending PR comments as one review";
    CommitFlow => "commit_flow", "commit staged changes";
    CommitExtend => "commit_extend", "extend the last commit with staged changes, keeping its message";
    CommitAmend => "commit_amend", "amend the last commit with staged changes and edit its message";
    CommitReword => "commit_reword", "reword the last commit's message";
    BranchCheckout => "branch_checkout", "switch to a branch";
    BranchCreateCheckout => "branch_create_checkout", "create a branch and switch to it";
    BranchCreate => "branch_create", "create a branch";
    BranchDelete => "branch_delete", "delete a branch";
    OpenWorktrees => "open_worktrees", "see the worktree list";
    WorktreeOpen => "worktree_open", "open a worktree in a tab";
    WorktreeCreate => "worktree_create", "create a branch in a new worktree";
    WorktreeCheckout => "worktree_checkout", "check out a branch in a new worktree";
    WorktreeRemove => "worktree_remove", "remove a worktree";
    PrWorktree => "pr_worktree", "check out the pull request in its own worktree";
    RequestReviewer => "request_reviewer", "request a reviewer";
    LogView => "log_view", "see the commit log";
    LogAllBranches => "log_all_branches", "see every branch's log as a graph";
    Push => "push", "push to upstream";
    PushSetUpstream => "push_set_upstream", "push and set upstream";
    Pull => "pull", "pull from upstream";
    Fetch => "fetch", "fetch from the remote";
    FetchAll => "fetch_all", "fetch all remotes";
    StashPush => "stash_push", "stash uncommitted changes";
    StashPop => "stash_pop", "restore the latest stash";
    ChangeNew => "change_new", "start a new change on top of this one";
    ChangeEdit => "change_edit", "edit this change in the working copy";
    ChangeDescribe => "change_describe", "describe this change";
    ChangeSquash => "change_squash", "squash this change into its parent";
    ChangeAbandon => "change_abandon", "abandon this change";
    ChangeUndo => "change_undo", "undo the last jj operation";
    ChangeRedo => "change_redo", "redo the last undone jj operation";
    NextHunk => "next_hunk", "go to the next hunk";
    PrevHunk => "prev_hunk", "go to the previous hunk";
    NextFunction => "next_function", "go to the next function";
    PrevFunction => "prev_function", "go to the previous function";
    DeleteComment => "delete_comment", "delete the comment under the cursor";
    DeleteAllComments => "delete_all_comments", "delete every comment of this review not yet posted";
    ClaimComment => "claim_comment", "make the agent's comment under the cursor your own";
    ClaimAllComments => "claim_all_comments", "make every agent comment of this review your own";
    NextComment => "next_comment", "go to the next comment";
    PrevComment => "prev_comment", "go to the previous comment";
    HalfPageDown => "half_page_down", "scroll down half a page";
    HalfPageUp => "half_page_up", "scroll up half a page";
    FullPageDown => "full_page_down", "scroll down a page";
    FullPageUp => "full_page_up", "scroll up a page";
    CenterCursor => "center_cursor", "scroll the cursor line to the middle";
    CursorTop => "cursor_top", "scroll the cursor line to the top";
    CursorBottom => "cursor_bottom", "scroll the cursor line to the bottom";
    ExpandContext => "expand_context", "show more lines around each change";
    CollapseContext => "collapse_context", "show fewer lines around each change";
    ExpandWholeFile => "expand_whole_file", "show the whole file";
    SwitchTheme => "switch_theme", "change the theme";
    ToggleBots => "toggle_bots", "hide or show bot comments";
    SwitchDiffAlgorithm => "switch_diff_algorithm", "change the diff algorithm";
    Comment => "comment", "comment on this line";
    Suggest => "suggest", "suggest a change";
    /// Add a suggestion block to the open comment.
    AddSuggestion => "add_suggestion", "add a suggestion block to this comment";
    VisualSelect => "visual_select", "select several rows";
    Reply => "reply", "reply to this comment";
    Resolve => "resolve", "resolve this comment";
    MarkViewed => "mark_viewed", "mark this file or folder as viewed";
    CopyFileFeedback => "copy_file_feedback", "copy this file's comments as markdown, or the selection";
    CopyAllFeedback => "copy_all_feedback", "copy every comment as markdown";
    CopyUrl => "copy_url", "copy the web link";
    OpenUrl => "open_url", "open the web link in the browser";
    Yank => "yank", "copy what the cursor is on";
    Search => "search", "search";
    SearchNext => "search_next", "go to the next match";
    SearchPrev => "search_prev", "go to the previous match";
    OpenEditor => "open_editor", "open this file in your editor";
    /// Hand the focused text box to `$EDITOR`.
    EditExternally => "edit_externally", "edit this text in your editor";
    OpenFilePicker => "open_file_picker", "find a file in the repository";
    OpenFigureGraph => "open_figure_graph", "open the diagram under the cursor full screen";
    SymbolLens => "symbol_lens", "find references to a symbol on this line (again for the next one)";
    SymbolLensBack => "symbol_lens_back", "find references to a symbol on this line (again for the previous one)";
    Blame => "blame", "blame this file: see who last changed each line";
    ToggleBlame => "toggle_blame", "show or hide the blame column";
    OlderVersion => "older_version", "show this file's older version";
    NewerVersion => "newer_version", "show this file's newer version";
    FileHistory => "file_history", "list this file's history";
    SendFeedback => "send_feedback", "send your comments to the waiting agent";
    Help => "help", "show the keys";
    Palette => "palette", "search all commands";
    Quit => "quit", "quit";
    Back => "back", "go back";
    SetLanguage => "set_language", "set the language this file highlights as";
    NextTab => "next_tab", "switch to the next project";
    PrevTab => "prev_tab", "switch to the previous project";
    AddProject => "add_project", "add a project as a tab";
    CloseTab => "close_tab", "close this project";
    GoTab1 => "tab_1", "switch to project tab 1";
    GoTab2 => "tab_2", "switch to project tab 2";
    GoTab3 => "tab_3", "switch to project tab 3";
    GoTab4 => "tab_4", "switch to project tab 4";
    GoTab5 => "tab_5", "switch to project tab 5";
    GoTab6 => "tab_6", "switch to project tab 6";
    GoTab7 => "tab_7", "switch to project tab 7";
    GoTab8 => "tab_8", "switch to project tab 8";
    GoTab9 => "tab_9", "switch to project tab 9";
}

/// Which screen's keymap is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    Status,
    Diff,
    Log,
    CiLog,
    /// The CI pipeline graph.
    Graph,
    Prs,
    /// One pull request's page.
    Pr,
    /// The file view, with or without its blame column.
    File,
    Stats,
    Worktrees,
    /// Tab keys, resolved on every screen.
    Tabs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved {
    Action(Action),
    Transient(TransientKind),
    /// The caller keeps the pending buffer and applies a timeout.
    Pending,
    Unbound,
}

#[derive(Debug, Clone)]
pub struct Keymap {
    bindings: Vec<(Chord, Action)>,
    /// Invariant: a prefix key is never also a leaf in the same context.
    prefixes: Vec<(KeyPress, TransientKind)>,
}

const STATUS_DEFAULTS: &[(&str, Action)] = &[
    ("V", Action::VisualSelect),
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("m", Action::MarkViewed),
    ("<c-n>", Action::NextSection),
    ("<c-p>", Action::PrevSection),
    ("<tab>", Action::ToggleFold),
    ("s", Action::Stage),
    ("u", Action::Unstage),
    ("S", Action::StageAll),
    ("U", Action::UnstageAll),
    ("x", Action::Discard),
    ("<c-r>", Action::Refresh),
    ("<cr>", Action::Open),
    ("D", Action::OpenReviewDiff),
    ("T", Action::SwitchTheme),
    ("o", Action::OpenRuns),
    // this screen is mostly groups, so the brackets step groups here
    ("[", Action::PrevSection),
    ("]", Action::NextSection),
    ("e", Action::OpenEditor),
    ("<c-g>", Action::EditExternally),
    ("gf", Action::OpenFilePicker),
    ("B", Action::Blame),
    ("L", Action::OpenStats),
    ("$", Action::CommandOutput),
    ("y", Action::Yank),
    ("Z", Action::SendFeedback),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
];

/// The config name is the transient's `name()`: `[keys.status] commit = "x"`.
const STATUS_PREFIXES: &[(&str, TransientKind)] = &[
    ("c", TransientKind::Commit),
    ("b", TransientKind::Branch),
    ("d", TransientKind::Diff),
    ("l", TransientKind::Log),
    ("P", TransientKind::Push),
    ("p", TransientKind::Pull),
    ("f", TransientKind::Fetch),
    ("z", TransientKind::Stash),
    ("C", TransientKind::Change),
    ("w", TransientKind::Worktree),
];

// the runs list shares this keymap, and there `f` opens the runs filter
const LOG_PREFIXES: &[(&str, TransientKind)] = &[
    ("c", TransientKind::Change),
    ("f", TransientKind::LogFilter),
];

const PRS_PREFIXES: &[(&str, TransientKind)] = &[("f", TransientKind::PrFilter)];

// with the comment list focused, `f` opens the comment filter
const DIFF_PREFIXES: &[(&str, TransientKind)] = &[("f", TransientKind::FileFilter)];

const PR_PREFIXES: &[(&str, TransientKind)] = &[("f", TransientKind::CommentFilter)];

const NO_PREFIXES: &[(&str, TransientKind)] = &[];

const DIFF_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("<c-f>", Action::FullPageDown),
    ("<c-b>", Action::FullPageUp),
    ("<c-n>", Action::NextFile),
    ("<c-p>", Action::PrevFile),
    ("J", Action::NextFile),
    ("K", Action::PrevFile),
    ("u", Action::NextUnviewed),
    ("U", Action::UnviewAll),
    ("s", Action::Stage),
    ("t", Action::CycleSidebarMode),
    ("T", Action::SwitchTheme),
    ("H", Action::ToggleBots),
    ("<c-a>", Action::SwitchDiffAlgorithm),
    ("h", Action::MoveLeft),
    ("l", Action::MoveRight),
    ("<left>", Action::MoveLeft),
    ("<right>", Action::MoveRight),
    ("zz", Action::CenterCursor),
    ("zt", Action::CursorTop),
    ("zb", Action::CursorBottom),
    ("za", Action::ToggleFold),
    ("<tab>", Action::ToggleFold),
    ("zR", Action::OpenAllFolds),
    ("zM", Action::FoldAll),
    ("zm", Action::FoldMore),
    ("zr", Action::FoldLess),
    ("+", Action::ExpandContext),
    ("-", Action::CollapseContext),
    ("=", Action::ExpandWholeFile),
    ("|", Action::ToggleSideBySide),
    ("<cr>", Action::Open),
    ("<c-r>", Action::Refresh),
    ("[", Action::PrevHunk),
    ("]", Action::NextHunk),
    ("(", Action::PrevFunction),
    (")", Action::NextFunction),
    ("{", Action::PrevComment),
    ("}", Action::NextComment),
    ("c", Action::Comment),
    ("gs", Action::Suggest),
    ("<c-s>", Action::AddSuggestion),
    ("V", Action::VisualSelect),
    ("r", Action::Reply),
    ("R", Action::Resolve),
    ("d", Action::DeleteComment),
    ("D", Action::DeleteAllComments),
    ("M", Action::ClaimComment),
    ("A", Action::ClaimAllComments),
    ("m", Action::MarkViewed),
    ("y", Action::CopyFileFeedback),
    ("Y", Action::CopyAllFeedback),
    ("gy", Action::CopyUrl),
    ("gx", Action::OpenUrl),
    ("e", Action::OpenEditor),
    ("<c-g>", Action::EditExternally),
    ("gf", Action::OpenFilePicker),
    ("o", Action::OpenFigureGraph),
    ("*", Action::SymbolLens),
    ("#", Action::SymbolLensBack),
    ("B", Action::Blame),
    ("Z", Action::SendFeedback),
    ("C", Action::CommentsOverview),
    ("S", Action::SubmitReview),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
    ("gl", Action::SetLanguage),
];

const FILE_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("<c-f>", Action::FullPageDown),
    ("<c-b>", Action::FullPageUp),
    ("zz", Action::CenterCursor),
    ("zt", Action::CursorTop),
    ("zb", Action::CursorBottom),
    ("b", Action::ToggleBlame),
    // the brackets step the blame column's commit blocks here
    ("[", Action::PrevSection),
    ("]", Action::NextSection),
    ("{", Action::OlderVersion),
    ("}", Action::NewerVersion),
    ("H", Action::FileHistory),
    ("<cr>", Action::Open),
    ("e", Action::OpenEditor),
    ("V", Action::VisualSelect),
    ("c", Action::Comment),
    ("r", Action::Reply),
    ("R", Action::Resolve),
    ("d", Action::DeleteComment),
    ("y", Action::CopyFileFeedback),
    ("Y", Action::CopyAllFeedback),
    ("gy", Action::CopyUrl),
    ("gx", Action::OpenUrl),
    ("T", Action::SwitchTheme),
    ("gf", Action::OpenFilePicker),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
    ("gl", Action::SetLanguage),
];

const LOG_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("<c-f>", Action::FullPageDown),
    ("<c-b>", Action::FullPageUp),
    ("V", Action::VisualSelect),
    ("y", Action::Yank),
    ("<cr>", Action::Open),
    ("<c-r>", Action::Refresh),
    ("]", Action::NextSection),
    ("[", Action::PrevSection),
    ("B", Action::Blame),
    ("gf", Action::OpenFilePicker),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
];

const CI_LOG_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("<c-f>", Action::FullPageDown),
    ("<c-b>", Action::FullPageUp),
    ("<tab>", Action::ToggleFold),
    ("<cr>", Action::ToggleFold),
    ("V", Action::VisualSelect),
    ("y", Action::Yank),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
];

const PRS_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("<c-f>", Action::FullPageDown),
    ("<c-b>", Action::FullPageUp),
    ("<cr>", Action::Open),
    ("D", Action::OpenPrDiff),
    ("b", Action::BranchCheckout),
    ("w", Action::PrWorktree),
    ("R", Action::RequestReviewer),
    ("y", Action::Yank),
    ("gy", Action::CopyUrl),
    ("gx", Action::OpenUrl),
    ("<c-r>", Action::Refresh),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
];

/// The page reuses the diff's comment verbs, and `[`/`]` step its cards the way
/// they step the status screen's groups.
const PR_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("<c-f>", Action::FullPageDown),
    ("<c-b>", Action::FullPageUp),
    ("]", Action::NextSection),
    ("[", Action::PrevSection),
    ("<c-n>", Action::NextSection),
    ("<c-p>", Action::PrevSection),
    ("za", Action::ToggleFold),
    ("<tab>", Action::ToggleFold),
    ("<cr>", Action::Open),
    ("D", Action::OpenPrDiff),
    ("c", Action::Comment),
    ("r", Action::Reply),
    ("b", Action::BranchCheckout),
    ("w", Action::PrWorktree),
    ("R", Action::RequestReviewer),
    ("y", Action::Yank),
    ("gy", Action::CopyUrl),
    ("gx", Action::OpenUrl),
    ("o", Action::OpenRuns),
    ("T", Action::SwitchTheme),
    ("H", Action::ToggleBots),
    ("<c-r>", Action::Refresh),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
];

const WORKTREES_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("<c-f>", Action::FullPageDown),
    ("<c-b>", Action::FullPageUp),
    ("<cr>", Action::Open),
    ("c", Action::WorktreeCreate),
    ("b", Action::WorktreeCheckout),
    ("x", Action::WorktreeRemove),
    ("y", Action::Yank),
    ("<c-r>", Action::Refresh),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
];

const TABS_DEFAULTS: &[(&str, Action)] = &[
    ("<a-l>", Action::NextTab),
    ("<a-h>", Action::PrevTab),
    ("<a-n>", Action::AddProject),
    ("<a-w>", Action::CloseTab),
    ("<a-1>", Action::GoTab1),
    ("<a-2>", Action::GoTab2),
    ("<a-3>", Action::GoTab3),
    ("<a-4>", Action::GoTab4),
    ("<a-5>", Action::GoTab5),
    ("<a-6>", Action::GoTab6),
    ("<a-7>", Action::GoTab7),
    ("<a-8>", Action::GoTab8),
    ("<a-9>", Action::GoTab9),
];

const STATS_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("<c-d>", Action::HalfPageDown),
    ("<c-u>", Action::HalfPageUp),
    ("s", Action::CycleSort),
    ("<c-r>", Action::Refresh),
    ("T", Action::SwitchTheme),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
];

const GRAPH_DEFAULTS: &[(&str, Action)] = &[
    ("j", Action::MoveDown),
    ("k", Action::MoveUp),
    ("h", Action::MoveLeft),
    ("l", Action::MoveRight),
    ("gg", Action::GoTop),
    ("G", Action::GoBottom),
    ("+", Action::ZoomIn),
    ("=", Action::ZoomIn),
    ("-", Action::ZoomOut),
    ("_", Action::ZoomOut),
    ("<cr>", Action::Open),
    ("/", Action::Search),
    ("n", Action::SearchNext),
    ("N", Action::SearchPrev),
    ("<c-k>", Action::Palette),
    ("?", Action::Help),
    ("q", Action::Back),
];

impl Keymap {
    /// Defaults, then config overrides, plus a warning for each entry that cannot apply.
    pub fn for_context(context: Context, keys: &KeysConfig) -> (Self, Vec<String>) {
        let (defaults, prefixes, overrides, section) = match context {
            Context::Status => (STATUS_DEFAULTS, STATUS_PREFIXES, &keys.status, "status"),
            Context::Diff => (DIFF_DEFAULTS, DIFF_PREFIXES, &keys.diff, "diff"),
            Context::Log => (LOG_DEFAULTS, LOG_PREFIXES, &keys.log, "log"),
            Context::CiLog => (CI_LOG_DEFAULTS, NO_PREFIXES, &keys.ci_log, "ci_log"),
            Context::Graph => (GRAPH_DEFAULTS, NO_PREFIXES, &keys.graph, "graph"),
            Context::Prs => (PRS_DEFAULTS, PRS_PREFIXES, &keys.prs, "prs"),
            Context::Pr => (PR_DEFAULTS, PR_PREFIXES, &keys.pr, "pr"),
            Context::File => (FILE_DEFAULTS, NO_PREFIXES, &keys.file, "file"),
            Context::Stats => (STATS_DEFAULTS, NO_PREFIXES, &keys.stats, "stats"),
            Context::Worktrees => (
                WORKTREES_DEFAULTS,
                NO_PREFIXES,
                &keys.worktrees,
                "worktrees",
            ),
            Context::Tabs => (TABS_DEFAULTS, NO_PREFIXES, &keys.tabs, "tabs"),
        };
        let mut keymap = Self {
            // a default that fails to parse vanishes silently; all_defaults_parse guards it
            bindings: defaults
                .iter()
                .filter_map(|(chord, action)| Some((parse_chord(chord).ok()?, *action)))
                .collect(),
            prefixes: prefixes
                .iter()
                .filter_map(|(chord, kind)| Some((single_press(chord)?, *kind)))
                .collect(),
        };
        let mut warnings = keymap.apply_overrides(overrides, section, defaults);
        warnings.extend(keymap.apply_prefix_overrides(overrides, section));
        warnings.extend(keymap.enforce_leaf_prefix(section));
        (keymap, warnings)
    }

    /// We resolve an unbound arrow at lookup so it never adds a help row and
    /// always follows the letter it mirrors.
    fn arrow_motion(&self, press: &KeyPress) -> Option<Action> {
        if press.ctrl || press.alt || press.shift {
            return None;
        }
        let action = match press.code {
            KeyCode::Up => Action::MoveUp,
            KeyCode::Down => Action::MoveDown,
            KeyCode::Left => Action::MoveLeft,
            KeyCode::Right => Action::MoveRight,
            _ => return None,
        };
        self.bindings
            .iter()
            .any(|(_, bound)| *bound == action)
            .then_some(action)
    }

    fn apply_overrides(
        &mut self,
        overrides: &BTreeMap<String, String>,
        section: &str,
        defaults: &[(&str, Action)],
    ) -> Vec<String> {
        let mut warnings = Vec::new();
        for (name, chord_str) in overrides {
            // apply_prefix_overrides owns the prefix names
            if self.prefixes.iter().any(|(_, kind)| kind.name() == name) {
                continue;
            }
            let Some(action) = Action::from_name(name) else {
                warnings.push(format!("unknown action `{name}` in [keys.{section}]"));
                continue;
            };
            let chord = match parse_chord(chord_str) {
                Ok(chord) => chord,
                Err(err) => {
                    warnings.push(format!("invalid chord for keys.{section}.{name}: {err}"));
                    continue;
                }
            };
            // a remap frees both the action's old key and the key's old action
            self.bindings.retain(|(c, a)| *a != action && *c != chord);
            self.bindings.push((chord, action));
        }
        // an exact match fires immediately, so a binding that is a strict
        // prefix of another chord makes the longer one unreachable
        for (chord, action) in &self.bindings {
            for (other, other_action) in &self.bindings {
                if other.len() > chord.len() && other.starts_with(chord) {
                    warnings.push(format!(
                        "binding {} for {} shadows chord {} ({}) in [keys.{section}]",
                        render_chord(chord),
                        action.name(),
                        render_chord(other),
                        other_action.name(),
                    ));
                }
            }
        }
        // a transient prefix fires on its key, so a chord starting with it is unreachable
        let new_bindings_that_clash: Vec<(Chord, Action)> = self
            .bindings
            .iter()
            .filter(|(chord, _)| {
                chord.len() > 1
                    && chord.first().is_some_and(|first| {
                        self.prefixes
                            .iter()
                            .any(|(prefix_key, _)| first == prefix_key)
                    })
            })
            .cloned()
            .collect();
        for (chord, action) in new_bindings_that_clash {
            let prefix_kind = chord.first().and_then(|first| {
                self.prefixes
                    .iter()
                    .find(|(k, _)| k == first)
                    .map(|(_, kind)| *kind)
            });
            if let Some(kind) = prefix_kind {
                warnings.push(format!(
                    "binding {} for {} is shadowed by {} prefix in [keys.{section}]; using default",
                    render_chord(&chord),
                    action.name(),
                    kind.name(),
                ));
                self.bindings.retain(|(c, _)| *c != chord);
                if let Some(def_chord) = defaults
                    .iter()
                    .find(|(_, a)| *a == action)
                    .and_then(|(s, _)| parse_chord(s).ok())
                    && !self.bindings.iter().any(|(c, _)| *c == def_chord)
                {
                    self.bindings.push((def_chord, action));
                }
            }
        }
        warnings
    }

    /// A prefix override is keyed by the transient name and must be a single key.
    fn apply_prefix_overrides(
        &mut self,
        overrides: &BTreeMap<String, String>,
        section: &str,
    ) -> Vec<String> {
        let mut warnings = Vec::new();
        for (key, kind) in &mut self.prefixes {
            let Some(chord_str) = overrides.get(kind.name()) else {
                continue;
            };
            match single_press(chord_str) {
                // enforce_leaf_prefix drops a duplicate prefix key
                Some(new_key) => *key = new_key,
                None => warnings.push(format!(
                    "[keys.{section}] {}: prefix chord {chord_str:?} must be a single key; using default",
                    kind.name()
                )),
            }
        }
        warnings
    }

    /// No key may be a leaf, a second prefix, or the first press of a
    /// multi-key chord as well as a prefix; we drop such a prefix and warn.
    fn enforce_leaf_prefix(&mut self, section: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let leaf_singletons: Vec<(KeyPress, Action)> = self
            .bindings
            .iter()
            .filter_map(|(chord, action)| match chord.as_slice() {
                [key] => Some((key.clone(), *action)),
                _ => None,
            })
            .collect();
        let chord_firsts: Vec<(KeyPress, Action)> = self
            .bindings
            .iter()
            .filter_map(|(chord, action)| {
                if chord.len() > 1 {
                    chord.first().map(|k| (k.clone(), *action))
                } else {
                    None
                }
            })
            .collect();
        let mut kept: Vec<(KeyPress, TransientKind)> = Vec::new();
        for (key, kind) in std::mem::take(&mut self.prefixes) {
            if let Some((_, action)) = leaf_singletons.iter().find(|(k, _)| *k == key) {
                warnings.push(format!(
                    "[keys.{section}] {} prefix on {} clashes with leaf {}; prefix dropped",
                    kind.name(),
                    render_chord(std::slice::from_ref(&key)),
                    action.name(),
                ));
                continue;
            }
            if let Some((_, action)) = chord_firsts.iter().find(|(k, _)| *k == key) {
                let full_chord = self
                    .bindings
                    .iter()
                    .find(|(_, a)| *a == *action)
                    .map_or(String::new(), |(c, _)| render_chord(c));
                warnings.push(format!(
                    "[keys.{section}] {} prefix on {} shadows chord {} ({}); prefix dropped",
                    kind.name(),
                    render_chord(std::slice::from_ref(&key)),
                    full_chord,
                    action.name(),
                ));
                continue;
            }
            if let Some((_, other)) = kept.iter().find(|(k, _)| *k == key) {
                warnings.push(format!(
                    "[keys.{section}] {} prefix on {} clashes with {} prefix; dropped",
                    kind.name(),
                    render_chord(std::slice::from_ref(&key)),
                    other.name(),
                ));
                continue;
            }
            kept.push((key, kind));
        }
        self.prefixes = kept;
        warnings
    }

    pub fn prefix_for(&self, press: &KeyPress) -> Option<TransientKind> {
        self.prefixes
            .iter()
            .find(|(key, _)| key == press)
            .map(|(_, kind)| *kind)
    }

    pub fn prefix_chord(&self, kind: TransientKind) -> Option<String> {
        self.prefixes
            .iter()
            .find(|(_, k)| *k == kind)
            .map(|(key, _)| render_chord(std::slice::from_ref(key)))
    }

    /// A dead sequence is dropped and the new key retried alone, so `c` then
    /// `j` still moves down.
    pub fn resolve(&self, pending: &mut Vec<KeyPress>, press: KeyPress) -> Resolved {
        if pending.is_empty()
            && let Some(kind) = self.prefix_for(&press)
        {
            return Resolved::Transient(kind);
        }
        pending.push(press.clone());
        match self.lookup(pending) {
            Lookup::Exact(action) => {
                pending.clear();
                Resolved::Action(action)
            }
            Lookup::Prefix => Resolved::Pending,
            Lookup::None if pending.len() > 1 => {
                pending.clear();
                match self.lookup(std::slice::from_ref(&press)) {
                    Lookup::Exact(action) => Resolved::Action(action),
                    Lookup::Prefix => {
                        pending.push(press);
                        Resolved::Pending
                    }
                    Lookup::None => self.arrow_or_unbound(&press),
                }
            }
            Lookup::None => {
                pending.clear();
                self.arrow_or_unbound(&press)
            }
        }
    }

    fn arrow_or_unbound(&self, press: &KeyPress) -> Resolved {
        self.arrow_motion(press)
            .map_or(Resolved::Unbound, Resolved::Action)
    }

    pub fn bindings(&self) -> &[(Chord, Action)] {
        &self.bindings
    }

    /// `None` when a remap stole the action's key.
    pub fn chord_for(&self, action: Action) -> Option<String> {
        self.bindings
            .iter()
            .find(|(_, a)| *a == action)
            .map(|(chord, _)| render_chord(chord))
    }

    pub fn continuations(&self, prefix: &[KeyPress]) -> Vec<(String, &'static str)> {
        let mut rest: Vec<(String, &'static str)> = Vec::new();
        for (chord, action) in &self.bindings {
            let Some(tail) = chord.strip_prefix(prefix).filter(|tail| !tail.is_empty()) else {
                continue;
            };
            let keys = render_chord(tail);
            if !rest.iter().any(|(seen, _)| *seen == keys) {
                rest.push((keys, action.label()));
            }
        }
        rest
    }

    fn lookup(&self, seq: &[KeyPress]) -> Lookup {
        if let Some((_, action)) = self.bindings.iter().find(|(chord, _)| chord == seq) {
            return Lookup::Exact(*action);
        }
        let is_prefix = self
            .bindings
            .iter()
            .any(|(chord, _)| chord.len() > seq.len() && chord.starts_with(seq));
        if is_prefix {
            Lookup::Prefix
        } else {
            Lookup::None
        }
    }
}

enum Lookup {
    Exact(Action),
    Prefix,
    None,
}

/// The inverse of `parse_chord`.
pub fn render_chord(chord: &[KeyPress]) -> String {
    chord.iter().map(render_press).collect()
}

fn render_press(press: &KeyPress) -> String {
    let key = match press.code {
        KeyCode::Char(' ') => "space".to_owned(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "cr".to_owned(),
        KeyCode::Tab => "tab".to_owned(),
        KeyCode::Esc => "esc".to_owned(),
        other => format!("{other:?}").to_ascii_lowercase(),
    };
    let mut mods = String::new();
    if press.ctrl {
        mods.push_str("c-");
    }
    if press.alt {
        mods.push_str("a-");
    }
    // letters carry shift in their case; only non-letters need the prefix
    if press.shift && !matches!(press.code, KeyCode::Char(c) if c.is_alphabetic()) {
        mods.push_str("s-");
    }
    if mods.is_empty() && matches!(press.code, KeyCode::Char(c) if c != ' ') {
        key
    } else {
        format!("<{mods}{key}>")
    }
}

/// Letters carry shift in their case. We drop shift on other characters,
/// since `{` already encodes it and terminals disagree on reporting it.
pub fn press_from_event(event: &KeyEvent) -> KeyPress {
    let mods = event.modifiers;
    let (code, shift) = match event.code {
        KeyCode::Char(c) if c.is_alphabetic() => (KeyCode::Char(c), c.is_uppercase()),
        KeyCode::Char(c) => (KeyCode::Char(c), false),
        // terminals send shift+tab as BackTab or Tab+SHIFT; `<s-tab>` matches both
        KeyCode::BackTab => (KeyCode::Tab, true),
        code => (code, mods.contains(KeyModifiers::SHIFT)),
    };
    KeyPress {
        code,
        ctrl: mods.contains(KeyModifiers::CONTROL),
        alt: mods.contains(KeyModifiers::ALT),
        shift,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keymap(context: Context) -> Keymap {
        let (keymap, warnings) = Keymap::for_context(context, &KeysConfig::default());
        assert!(warnings.is_empty(), "default keymap warned: {warnings:?}");
        keymap
    }

    fn press(chord: &str) -> KeyPress {
        let mut presses = parse_chord(chord).expect("valid chord");
        assert_eq!(presses.len(), 1, "single press expected");
        presses.remove(0)
    }

    fn action_of(keymap: &Keymap, chord: &str) -> Option<Action> {
        let wanted = parse_chord(chord).expect("valid chord");
        keymap
            .bindings
            .iter()
            .find(|(bound, _)| *bound == wanted)
            .map(|(_, action)| *action)
    }

    #[test]
    fn all_defaults_parse() {
        for (defaults, context) in [
            (STATUS_DEFAULTS, Context::Status),
            (DIFF_DEFAULTS, Context::Diff),
            (LOG_DEFAULTS, Context::Log),
            (CI_LOG_DEFAULTS, Context::CiLog),
            (GRAPH_DEFAULTS, Context::Graph),
            (PRS_DEFAULTS, Context::Prs),
            (PR_DEFAULTS, Context::Pr),
            (FILE_DEFAULTS, Context::File),
            (STATS_DEFAULTS, Context::Stats),
        ] {
            let (keymap, _) = Keymap::for_context(context, &KeysConfig::default());
            for (chord, action) in defaults {
                assert_eq!(
                    action_of(&keymap, chord),
                    Some(*action),
                    "{context:?} lost {chord}"
                );
            }
        }
    }

    #[test]
    fn defaults_resolve() {
        let keymap = keymap(Context::Status);
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("j")),
            Resolved::Action(Action::MoveDown)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("<c-r>")),
            Resolved::Action(Action::Refresh)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("q")),
            Resolved::Action(Action::Back)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("?")),
            Resolved::Action(Action::Help)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("D")),
            Resolved::Action(Action::OpenReviewDiff)
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn chord_for_renders_defaults_and_overrides() {
        let keymap = keymap(Context::Status);
        assert_eq!(
            keymap.chord_for(Action::ToggleFold).as_deref(),
            Some("<tab>")
        );
        // commit_flow is a transient leaf now, not a top-level leaf
        assert_eq!(keymap.chord_for(Action::CommitFlow), None);
        assert_eq!(keymap.chord_for(Action::Comment), None, "unbound in status");

        let mut keys = KeysConfig::default();
        keys.status.insert("stage".to_owned(), "<c-s>".to_owned());
        let (keymap, _) = Keymap::for_context(Context::Status, &keys);
        assert_eq!(keymap.chord_for(Action::Stage).as_deref(), Some("<c-s>"));
    }

    #[test]
    fn status_prefixes_open_transients() {
        let keymap = keymap(Context::Status);
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("c")),
            Resolved::Transient(TransientKind::Commit)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("b")),
            Resolved::Transient(TransientKind::Branch)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("l")),
            Resolved::Transient(TransientKind::Log)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("P")),
            Resolved::Transient(TransientKind::Push)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("p")),
            Resolved::Transient(TransientKind::Pull)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("f")),
            Resolved::Transient(TransientKind::Fetch)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("z")),
            Resolved::Transient(TransientKind::Stash)
        );
        assert!(pending.is_empty(), "a prefix never leaves a pending buffer");
        assert_eq!(
            keymap.prefix_chord(TransientKind::Commit).as_deref(),
            Some("c")
        );
        assert_eq!(
            keymap.prefix_chord(TransientKind::Branch).as_deref(),
            Some("b")
        );
        assert_eq!(
            keymap.prefix_chord(TransientKind::Push).as_deref(),
            Some("P")
        );
    }

    #[test]
    fn a_prefix_key_is_not_a_leaf() {
        let keymap = keymap(Context::Status);
        assert!(keymap.bindings.iter().all(|(chord, _)| {
            !matches!(chord.as_slice(), [k] if matches!(k.code, KeyCode::Char('c' | 'b' | 'l')) && !k.ctrl && !k.alt)
        }));
    }

    #[test]
    fn prefix_override_remaps_the_transient_key() {
        let mut keys = KeysConfig::default();
        keys.status.insert("commit".to_owned(), "<c-c>".to_owned());
        let (keymap, warnings) = Keymap::for_context(Context::Status, &keys);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("<c-c>")),
            Resolved::Transient(TransientKind::Commit)
        );
        assert_eq!(keymap.prefix_for(&press("c")), None);
    }

    #[test]
    fn a_prefix_clashing_with_a_leaf_is_dropped_with_a_warning() {
        let mut keys = KeysConfig::default();
        keys.status.insert("commit".to_owned(), "s".to_owned());
        let (keymap, warnings) = Keymap::for_context(Context::Status, &keys);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("commit"), "{warnings:?}");
        assert!(warnings[0].contains("stage"), "{warnings:?}");
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("s")),
            Resolved::Action(Action::Stage)
        );
        assert_eq!(keymap.prefix_for(&press("s")), None);
    }

    #[test]
    fn diff_context_binds_review_keys() {
        let keymap = keymap(Context::Diff);
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("c")),
            Resolved::Action(Action::Comment)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("V")),
            Resolved::Action(Action::VisualSelect)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("Y")),
            Resolved::Action(Action::CopyAllFeedback)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("o")),
            Resolved::Action(Action::OpenFigureGraph)
        );
    }

    #[test]
    fn copy_keys_mean_the_same_on_every_screen() {
        let resolve = |context: Context, keys: &[&str]| {
            let keymap = keymap(context);
            let mut pending = Vec::new();
            keys.iter()
                .map(|key| keymap.resolve(&mut pending, press(key)))
                .last()
        };
        for context in [
            Context::Status,
            Context::Log,
            Context::CiLog,
            Context::Prs,
            Context::Pr,
            Context::Worktrees,
        ] {
            assert_eq!(
                resolve(context, &["y"]),
                Some(Resolved::Action(Action::Yank)),
                "{context:?}"
            );
        }
        for context in [Context::Diff, Context::File] {
            assert_eq!(
                resolve(context, &["y"]),
                Some(Resolved::Action(Action::CopyFileFeedback)),
                "{context:?}"
            );
            assert_eq!(
                resolve(context, &["Y"]),
                Some(Resolved::Action(Action::CopyAllFeedback)),
                "{context:?}"
            );
        }
        for context in [Context::Diff, Context::File, Context::Prs, Context::Pr] {
            assert_eq!(
                resolve(context, &["g", "y"]),
                Some(Resolved::Action(Action::CopyUrl)),
                "{context:?}"
            );
            assert_eq!(
                resolve(context, &["g", "x"]),
                Some(Resolved::Action(Action::OpenUrl)),
                "{context:?}"
            );
        }
    }

    #[test]
    fn config_override_wins() {
        let mut keys = KeysConfig::default();
        keys.status.insert("refresh".to_owned(), "R".to_owned());
        let (keymap, warnings) = Keymap::for_context(Context::Status, &keys);
        assert!(warnings.is_empty());
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("R")),
            Resolved::Action(Action::Refresh)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("<c-r>")),
            Resolved::Unbound
        );
    }

    #[test]
    fn override_steals_key_from_other_action() {
        let mut keys = KeysConfig::default();
        keys.status.insert("stage".to_owned(), "j".to_owned());
        let (keymap, _) = Keymap::for_context(Context::Status, &keys);
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("j")),
            Resolved::Action(Action::Stage)
        );
    }

    #[test]
    fn unknown_action_name_warns() {
        let mut keys = KeysConfig::default();
        keys.status.insert("warp_speed".to_owned(), "w".to_owned());
        let (_, warnings) = Keymap::for_context(Context::Status, &keys);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("warp_speed"));
        assert!(warnings[0].contains("keys.status"));
    }

    #[test]
    fn override_creating_a_prefix_collision_warns() {
        let mut keys = KeysConfig::default();
        keys.status.insert("stage".to_owned(), "g".to_owned());
        let (keymap, warnings) = Keymap::for_context(Context::Status, &keys);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("binding g for stage shadows chord gg (go_top)")),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("shadows chord gf (open_file_picker)")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().all(|w| w.contains("[keys.status]")),
            "{warnings:?}"
        );
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("g")),
            Resolved::Action(Action::Stage)
        );
    }

    #[test]
    fn overriding_to_a_longer_chord_warns_about_the_shadowing_default() {
        let mut keys = KeysConfig::default();
        keys.diff.insert("resolve".to_owned(), "cV".to_owned());
        let (_, warnings) = Keymap::for_context(Context::Diff, &keys);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("binding c for comment shadows chord cV (resolve)"),
            "{warnings:?}"
        );
    }

    #[test]
    fn non_colliding_overrides_stay_silent() {
        let mut keys = KeysConfig::default();
        keys.status.insert("stage".to_owned(), "<c-s>".to_owned());
        let (_, warnings) = Keymap::for_context(Context::Status, &keys);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn two_key_sequence_resolves() {
        let keymap = keymap(Context::Status);
        let mut pending = Vec::new();
        assert_eq!(keymap.resolve(&mut pending, press("g")), Resolved::Pending);
        assert_eq!(pending.len(), 1);
        assert_eq!(
            keymap.resolve(&mut pending, press("g")),
            Resolved::Action(Action::GoTop)
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn dangling_prefix_stays_pending() {
        let keymap = keymap(Context::Status);
        let mut pending = Vec::new();
        assert_eq!(keymap.resolve(&mut pending, press("g")), Resolved::Pending);
        assert_eq!(pending.len(), 1);
        assert_eq!(
            keymap.resolve(&mut pending, press("g")),
            Resolved::Action(Action::GoTop)
        );
    }

    #[test]
    fn unknown_key_clears_pending() {
        let keymap = keymap(Context::Status);
        let mut pending = Vec::new();
        assert_eq!(keymap.resolve(&mut pending, press("g")), Resolved::Pending);
        assert_eq!(keymap.resolve(&mut pending, press("z")), Resolved::Unbound);
        assert!(pending.is_empty());
    }

    #[test]
    fn dead_sequence_retries_new_key_alone() {
        let keymap = keymap(Context::Status);
        let mut pending = Vec::new();
        assert_eq!(keymap.resolve(&mut pending, press("g")), Resolved::Pending);
        assert_eq!(
            keymap.resolve(&mut pending, press("j")),
            Resolved::Action(Action::MoveDown)
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn shifted_symbol_event_matches_unshifted_chord() {
        // many terminals report `{` with the SHIFT modifier set
        let event = KeyEvent::new(KeyCode::Char('{'), KeyModifiers::SHIFT);
        assert_eq!(press_from_event(&event), press("{"));
    }

    #[test]
    fn uppercase_letter_event_carries_shift() {
        let event = KeyEvent::new(KeyCode::Char('Z'), KeyModifiers::SHIFT);
        assert_eq!(press_from_event(&event), press("Z"));
    }

    #[test]
    fn ctrl_event_matches_ctrl_chord() {
        let event = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        assert_eq!(press_from_event(&event), press("<c-r>"));
    }

    #[test]
    fn prefix_override_onto_first_key_of_chord_warns_and_falls_back() {
        let mut keys = KeysConfig::default();
        keys.status.insert("commit".to_owned(), "g".to_owned());
        let (keymap, warnings) = Keymap::for_context(Context::Status, &keys);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("commit"), "{warnings:?}");
        assert!(warnings[0].contains("gg"), "{warnings:?}");
        assert!(warnings[0].contains("go_top"), "{warnings:?}");
        assert_eq!(keymap.prefix_for(&press("g")), None);
        let mut pending = Vec::new();
        assert_eq!(keymap.resolve(&mut pending, press("g")), Resolved::Pending);
        assert_eq!(
            keymap.resolve(&mut pending, press("g")),
            Resolved::Action(Action::GoTop)
        );
    }

    #[test]
    fn leaf_override_onto_chord_starting_with_live_prefix_warns_and_falls_back() {
        let mut keys = KeysConfig::default();
        keys.status.insert("discard".to_owned(), "cx".to_owned());
        let (keymap, warnings) = Keymap::for_context(Context::Status, &keys);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("cx"), "{warnings:?}");
        assert!(warnings[0].contains("discard"), "{warnings:?}");
        assert!(warnings[0].contains("commit"), "{warnings:?}");
        let mut pending = Vec::new();
        assert_eq!(
            keymap.resolve(&mut pending, press("x")),
            Resolved::Action(Action::Discard)
        );
        assert_eq!(
            keymap.resolve(&mut pending, press("c")),
            Resolved::Transient(TransientKind::Commit)
        );
    }

    fn resolved(keymap: &Keymap, chord: &str) -> Resolved {
        let mut pending = Vec::new();
        keymap.resolve(&mut pending, press(chord))
    }

    #[test]
    fn every_context_answers_arrows_wherever_it_answers_hjkl() {
        for context in [
            Context::Status,
            Context::Diff,
            Context::Log,
            Context::CiLog,
            Context::Graph,
            Context::Prs,
            Context::Pr,
            Context::File,
            Context::Stats,
        ] {
            let keymap = keymap(context);
            for (letter, arrow) in [
                ("j", "<down>"),
                ("k", "<up>"),
                ("h", "<left>"),
                ("l", "<right>"),
            ] {
                let Some(action) = action_of(&keymap, letter) else {
                    continue;
                };
                assert_eq!(
                    resolved(&keymap, arrow),
                    Resolved::Action(action),
                    "{context:?} binds {letter} but not {arrow}"
                );
            }
        }
    }

    #[test]
    fn an_arrow_follows_a_remapped_motion() {
        let mut keys = KeysConfig::default();
        keys.log.insert("move_down".to_owned(), "n".to_owned());
        let (keymap, warnings) = Keymap::for_context(Context::Log, &keys);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(resolved(&keymap, "n"), Resolved::Action(Action::MoveDown));
        assert_eq!(
            resolved(&keymap, "<down>"),
            Resolved::Action(Action::MoveDown)
        );
    }

    #[test]
    fn an_explicit_arrow_binding_wins_over_the_alias() {
        let mut keys = KeysConfig::default();
        keys.log.insert("go_bottom".to_owned(), "<down>".to_owned());
        let (keymap, _) = Keymap::for_context(Context::Log, &keys);
        assert_eq!(
            resolved(&keymap, "<down>"),
            Resolved::Action(Action::GoBottom)
        );
    }

    #[test]
    fn an_arrow_alias_is_not_listed_as_its_own_binding() {
        let keymap = keymap(Context::Log);
        assert_eq!(action_of(&keymap, "<down>"), None);
    }

    #[test]
    fn defaults_remain_conflict_free_under_stricter_check() {
        for context in [
            Context::Status,
            Context::Diff,
            Context::Log,
            Context::CiLog,
            Context::Graph,
            Context::Prs,
            Context::Pr,
        ] {
            let (_, warnings) = Keymap::for_context(context, &KeysConfig::default());
            assert!(
                warnings.is_empty(),
                "default {context:?} keymap emitted unexpected warnings: {warnings:?}"
            );
        }
    }
}
