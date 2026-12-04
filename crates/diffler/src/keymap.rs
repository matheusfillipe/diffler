//! Key bindings: neogit-style defaults per screen, overridable from
//! `[keys.*]` config sections, with multi-key sequence resolution.

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::{Chord, KeyPress, KeysConfig, parse_chord, single_press};
use crate::transient::TransientKind;

/// Everything a key can do. Defined as the full superset so config action
/// names stay stable across screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    MoveDown,
    MoveUp,
    MoveLeft,
    MoveRight,
    GoTop,
    GoBottom,
    ZoomIn,
    ZoomOut,
    NextSection,
    PrevSection,
    NextFile,
    PrevFile,
    NextUnviewed,
    UnviewAll,
    CycleSidebarMode,
    ToggleFold,
    OpenAllFolds,
    FoldAll,
    FoldMore,
    FoldLess,
    ToggleSideBySide,
    Stage,
    Unstage,
    StageAll,
    UnstageAll,
    Discard,
    Refresh,
    Open,
    OpenReviewDiff,
    OpenPrDiff,
    DiffBase,
    DiffLastCommit,
    DiffBranch,
    DiffCommit,
    DiffWorkingTree,
    OpenRuns,
    OpenPrs,
    PrFilterAll,
    PrFilterReview,
    PrFilterMine,
    PrFilterInvolves,
    PrFilterNoDrafts,
    PrFilterPassing,
    PrFilterLabel,
    PrFilterAuthor,
    PrFilterSearch,
    CreatePr,
    CommentsOverview,
    OpenStats,
    /// Open what the last failed git command printed.
    CommandOutput,
    CycleSort,
    SubmitReview,
    CommitFlow,
    CommitExtend,
    CommitAmend,
    CommitReword,
    BranchCheckout,
    BranchCreateCheckout,
    BranchCreate,
    BranchDelete,
    OpenWorktrees,
    WorktreeOpen,
    WorktreeCreate,
    WorktreeCheckout,
    WorktreeRemove,
    PrWorktree,
    RequestReviewer,
    LogView,
    LogAllBranches,
    Push,
    PushSetUpstream,
    Pull,
    Fetch,
    FetchAll,
    StashPush,
    StashPop,
    ChangeNew,
    ChangeEdit,
    ChangeDescribe,
    ChangeSquash,
    ChangeAbandon,
    ChangeUndo,
    ChangeRedo,
    NextHunk,
    PrevHunk,
    NextFunction,
    PrevFunction,
    DeleteComment,
    DeleteAllComments,
    ClaimComment,
    ClaimAllComments,
    NextComment,
    PrevComment,
    HalfPageDown,
    HalfPageUp,
    FullPageDown,
    FullPageUp,
    CenterCursor,
    CursorTop,
    CursorBottom,
    ExpandContext,
    CollapseContext,
    ExpandWholeFile,
    SwitchTheme,
    ToggleBots,
    SwitchDiffAlgorithm,
    Comment,
    Suggest,
    /// Add a suggestion block to the open comment.
    AddSuggestion,
    VisualSelect,
    Reply,
    Resolve,
    MarkViewed,
    CopyFileFeedback,
    CopyAllFeedback,
    CopyUrl,
    OpenUrl,
    Yank,
    Search,
    SearchNext,
    SearchPrev,
    OpenEditor,
    /// Hand the focused text box to `$EDITOR`.
    EditExternally,
    OpenFilePicker,
    OpenFigureGraph,
    SymbolLens,
    SymbolLensBack,
    Blame,
    ToggleBlame,
    OlderVersion,
    NewerVersion,
    FileHistory,
    SendFeedback,
    Help,
    Palette,
    Quit,
    Back,
    SetLanguage,
    NextTab,
    PrevTab,
    AddProject,
    CloseTab,
    GoTab1,
    GoTab2,
    GoTab3,
    GoTab4,
    GoTab5,
    GoTab6,
    GoTab7,
    GoTab8,
    GoTab9,
}

impl Action {
    /// Config-facing identifier: `snake_case` of the variant name.
    #[allow(clippy::too_many_lines)] // one arm per action, straight-line by design
    pub fn name(self) -> &'static str {
        match self {
            Self::MoveDown => "move_down",
            Self::MoveUp => "move_up",
            Self::MoveLeft => "move_left",
            Self::MoveRight => "move_right",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::GoTop => "go_top",
            Self::GoBottom => "go_bottom",
            Self::NextSection => "next_section",
            Self::PrevSection => "prev_section",
            Self::NextFile => "next_file",
            Self::PrevFile => "prev_file",
            Self::NextUnviewed => "next_unviewed",
            Self::UnviewAll => "unview_all",
            Self::CycleSidebarMode => "cycle_sidebar_mode",
            Self::ToggleFold => "toggle_fold",
            Self::OpenAllFolds => "open_all_folds",
            Self::FoldAll => "fold_all",
            Self::FoldMore => "fold_more",
            Self::FoldLess => "fold_less",
            Self::ToggleSideBySide => "toggle_side_by_side",
            Self::Stage => "stage",
            Self::Unstage => "unstage",
            Self::StageAll => "stage_all",
            Self::UnstageAll => "unstage_all",
            Self::Discard => "discard",
            Self::Refresh => "refresh",
            Self::Open => "open",
            Self::OpenReviewDiff => "open_review_diff",
            Self::OpenPrDiff => "open_pr_diff",
            Self::DiffBase => "diff_base",
            Self::DiffLastCommit => "diff_last_commit",
            Self::DiffBranch => "diff_branch",
            Self::DiffCommit => "diff_commit",
            Self::DiffWorkingTree => "diff_working_tree",
            Self::OpenRuns => "open_runs",
            Self::OpenPrs => "open_prs",
            Self::PrFilterAll => "pr_filter_all",
            Self::PrFilterReview => "pr_filter_review",
            Self::PrFilterMine => "pr_filter_mine",
            Self::PrFilterInvolves => "pr_filter_involves",
            Self::PrFilterNoDrafts => "pr_filter_no_drafts",
            Self::PrFilterPassing => "pr_filter_passing",
            Self::PrFilterLabel => "pr_filter_label",
            Self::PrFilterAuthor => "pr_filter_author",
            Self::PrFilterSearch => "pr_filter_search",
            Self::CreatePr => "create_pr",
            Self::CommentsOverview => "comments_overview",
            Self::OpenStats => "open_stats",
            Self::CommandOutput => "command_output",
            Self::CycleSort => "cycle_sort",
            Self::SubmitReview => "submit_review",
            Self::CommitFlow => "commit_flow",
            Self::CommitExtend => "commit_extend",
            Self::CommitAmend => "commit_amend",
            Self::CommitReword => "commit_reword",
            Self::BranchCheckout => "branch_checkout",
            Self::BranchCreateCheckout => "branch_create_checkout",
            Self::BranchCreate => "branch_create",
            Self::BranchDelete => "branch_delete",
            Self::OpenWorktrees => "open_worktrees",
            Self::WorktreeOpen => "worktree_open",
            Self::WorktreeCreate => "worktree_create",
            Self::WorktreeCheckout => "worktree_checkout",
            Self::WorktreeRemove => "worktree_remove",
            Self::PrWorktree => "pr_worktree",
            Self::RequestReviewer => "request_reviewer",
            Self::LogView => "log_view",
            Self::LogAllBranches => "log_all_branches",
            Self::Push => "push",
            Self::PushSetUpstream => "push_set_upstream",
            Self::Pull => "pull",
            Self::Fetch => "fetch",
            Self::FetchAll => "fetch_all",
            Self::StashPush => "stash_push",
            Self::StashPop => "stash_pop",
            Self::ChangeNew => "change_new",
            Self::ChangeEdit => "change_edit",
            Self::ChangeDescribe => "change_describe",
            Self::ChangeSquash => "change_squash",
            Self::ChangeAbandon => "change_abandon",
            Self::ChangeUndo => "change_undo",
            Self::ChangeRedo => "change_redo",
            Self::NextHunk => "next_hunk",
            Self::NextFunction => "next_function",
            Self::PrevFunction => "prev_function",
            Self::DeleteComment => "delete_comment",
            Self::DeleteAllComments => "delete_all_comments",
            Self::ClaimComment => "claim_comment",
            Self::ClaimAllComments => "claim_all_comments",
            Self::PrevHunk => "prev_hunk",
            Self::NextComment => "next_comment",
            Self::PrevComment => "prev_comment",
            Self::HalfPageDown => "half_page_down",
            Self::HalfPageUp => "half_page_up",
            Self::FullPageDown => "full_page_down",
            Self::FullPageUp => "full_page_up",
            Self::CenterCursor => "center_cursor",
            Self::CursorTop => "cursor_top",
            Self::CursorBottom => "cursor_bottom",
            Self::ExpandContext => "expand_context",
            Self::CollapseContext => "collapse_context",
            Self::ExpandWholeFile => "expand_whole_file",
            Self::SwitchTheme => "switch_theme",
            Self::ToggleBots => "toggle_bots",
            Self::SwitchDiffAlgorithm => "switch_diff_algorithm",
            Self::Comment => "comment",
            Self::Suggest => "suggest",
            Self::AddSuggestion => "add_suggestion",
            Self::VisualSelect => "visual_select",
            Self::Reply => "reply",
            Self::Resolve => "resolve",
            Self::MarkViewed => "mark_viewed",
            Self::CopyFileFeedback => "copy_file_feedback",
            Self::CopyAllFeedback => "copy_all_feedback",
            Self::CopyUrl => "copy_url",
            Self::OpenUrl => "open_url",
            Self::Yank => "yank",
            Self::Search => "search",
            Self::SearchNext => "search_next",
            Self::SearchPrev => "search_prev",
            Self::OpenEditor => "open_editor",
            Self::EditExternally => "edit_externally",
            Self::OpenFilePicker => "open_file_picker",
            Self::OpenFigureGraph => "open_figure_graph",
            Self::SymbolLens => "symbol_lens",
            Self::SymbolLensBack => "symbol_lens_back",
            Self::Blame => "blame",
            Self::ToggleBlame => "toggle_blame",
            Self::OlderVersion => "older_version",
            Self::NewerVersion => "newer_version",
            Self::FileHistory => "file_history",
            Self::SendFeedback => "send_feedback",
            Self::Help => "help",
            Self::Palette => "palette",
            Self::Quit => "quit",
            Self::Back => "back",
            Self::SetLanguage => "set_language",
            Self::NextTab => "next_tab",
            Self::PrevTab => "prev_tab",
            Self::AddProject => "add_project",
            Self::CloseTab => "close_tab",
            Self::GoTab1 => "tab_1",
            Self::GoTab2 => "tab_2",
            Self::GoTab3 => "tab_3",
            Self::GoTab4 => "tab_4",
            Self::GoTab5 => "tab_5",
            Self::GoTab6 => "tab_6",
            Self::GoTab7 => "tab_7",
            Self::GoTab8 => "tab_8",
            Self::GoTab9 => "tab_9",
        }
    }

    /// Human wording shared by the help popup and the command palette.
    #[allow(clippy::too_many_lines)] // one arm per action, straight-line by design
    pub fn label(self) -> &'static str {
        match self {
            Self::MoveDown => "move down",
            Self::MoveUp => "move up",
            Self::MoveLeft => "move left",
            Self::MoveRight => "move right",
            Self::GoTop => "go to top",
            Self::GoBottom => "go to bottom",
            Self::ZoomIn => "zoom the graph in",
            Self::ZoomOut => "zoom the graph out",
            Self::NextSection => "jump to the next section",
            Self::PrevSection => "jump to the previous section",
            Self::NextFile => "go to the next file",
            Self::PrevFile => "go to the previous file",
            Self::NextUnviewed => "jump to the next unviewed file",
            Self::UnviewAll => "mark every file unviewed",
            Self::CycleSidebarMode => "change how the file list is grouped",
            Self::ToggleFold => "fold or unfold the item under the cursor",
            Self::OpenAllFolds => {
                "unfold every hunk in this file, or every folder in the file tree"
            }
            Self::FoldAll => "fold every hunk in this file, or every folder in the file tree",
            Self::FoldMore => "fold the file tree one folder level more",
            Self::FoldLess => "unfold the file tree one folder level more",
            Self::ToggleSideBySide => "switch between unified and side-by-side diff",
            Self::Stage => "stage file, hunk or lines",
            Self::Unstage => "unstage file, hunk or lines",
            Self::StageAll => "stage everything",
            Self::UnstageAll => "unstage everything",
            Self::Discard => "discard the changes under the cursor",
            Self::Refresh => "reload",
            Self::Open => "open the item under the cursor",
            Self::OpenReviewDiff => "review all uncommitted changes",
            Self::OpenPrDiff => "open the pull request's diff",
            Self::DiffBase => "review everything since the base branch",
            Self::DiffLastCommit => "review the last commit plus uncommitted work",
            Self::DiffBranch => "review everything since a branch you pick",
            Self::DiffCommit => "review everything since a commit you pick",
            Self::DiffWorkingTree => "review only the uncommitted changes",
            Self::OpenRuns => "see CI runs",
            Self::OpenPrs => "list open pull requests",
            Self::PrFilterAll => "show every open pull request",
            Self::PrFilterReview => "show pull requests asking for your review",
            Self::PrFilterMine => "show your own pull requests",
            Self::PrFilterInvolves => "show pull requests involving you",
            Self::PrFilterNoDrafts => "hide or show draft pull requests",
            Self::PrFilterPassing => "show only pull requests with passing checks, or all",
            Self::PrFilterLabel => "filter pull requests by a label",
            Self::PrFilterAuthor => "filter pull requests by an author",
            Self::PrFilterSearch => "search pull requests with a GitHub query",
            Self::CreatePr => "open a pull request for this branch",
            Self::CommentsOverview => "show or hide the comment list",
            Self::OpenStats => "see lines of code per language",
            Self::CommandOutput => "see the last failed git output",
            Self::CycleSort => "sort by another column",
            Self::SubmitReview => "post your pending PR comments as one review",
            Self::CommitFlow => "commit staged changes",
            Self::CommitExtend => "extend the last commit with staged changes, keeping its message",
            Self::CommitAmend => "amend the last commit with staged changes and edit its message",
            Self::CommitReword => "reword the last commit's message",
            Self::BranchCheckout => "switch to a branch",
            Self::BranchCreateCheckout => "create a branch and switch to it",
            Self::BranchCreate => "create a branch",
            Self::BranchDelete => "delete a branch",
            Self::OpenWorktrees => "see the worktree list",
            Self::WorktreeOpen => "open a worktree in a tab",
            Self::WorktreeCreate => "create a branch in a new worktree",
            Self::WorktreeCheckout => "check out a branch in a new worktree",
            Self::WorktreeRemove => "remove a worktree",
            Self::PrWorktree => "check out the pull request in its own worktree",
            Self::RequestReviewer => "request a reviewer",
            Self::LogView => "see the commit log",
            Self::LogAllBranches => "see every branch's log as a graph",
            Self::Push => "push to upstream",
            Self::PushSetUpstream => "push and set upstream",
            Self::Pull => "pull from upstream",
            Self::Fetch => "fetch from the remote",
            Self::FetchAll => "fetch all remotes",
            Self::StashPush => "stash uncommitted changes",
            Self::StashPop => "restore the latest stash",
            Self::ChangeNew => "start a new change on top of this one",
            Self::ChangeEdit => "edit this change in the working copy",
            Self::ChangeDescribe => "describe this change",
            Self::ChangeSquash => "squash this change into its parent",
            Self::ChangeAbandon => "abandon this change",
            Self::ChangeUndo => "undo the last jj operation",
            Self::ChangeRedo => "redo the last undone jj operation",
            Self::NextHunk => "go to the next hunk",
            Self::PrevHunk => "go to the previous hunk",
            Self::NextFunction => "go to the next function",
            Self::PrevFunction => "go to the previous function",
            Self::DeleteComment => "delete the comment under the cursor",
            Self::DeleteAllComments => "delete every comment of this review not yet posted",
            Self::ClaimComment => "make the agent's comment under the cursor your own",
            Self::ClaimAllComments => "make every agent comment of this review your own",
            Self::NextComment => "go to the next comment",
            Self::PrevComment => "go to the previous comment",
            Self::HalfPageDown => "scroll down half a page",
            Self::HalfPageUp => "scroll up half a page",
            Self::FullPageDown => "scroll down a page",
            Self::FullPageUp => "scroll up a page",
            Self::CenterCursor => "scroll the cursor line to the middle",
            Self::CursorTop => "scroll the cursor line to the top",
            Self::CursorBottom => "scroll the cursor line to the bottom",
            Self::ExpandContext => "show more lines around each change",
            Self::CollapseContext => "show fewer lines around each change",
            Self::ExpandWholeFile => "show the whole file",
            Self::SwitchTheme => "change the theme",
            Self::ToggleBots => "hide or show bot comments",
            Self::SwitchDiffAlgorithm => "change the diff algorithm",
            Self::Comment => "comment on this line",
            Self::Suggest => "suggest a change",
            Self::AddSuggestion => "add a suggestion block to this comment",
            Self::VisualSelect => "select several rows",
            Self::Reply => "reply to this comment",
            Self::Resolve => "resolve this comment",
            Self::MarkViewed => "mark this file or folder as viewed",
            Self::CopyFileFeedback => "copy this file's comments as markdown, or the selection",
            Self::CopyAllFeedback => "copy every comment as markdown",
            Self::CopyUrl => "copy the web link",
            Self::OpenUrl => "open the web link in the browser",
            Self::Yank => "copy what the cursor is on",
            Self::Search => "search",
            Self::SearchNext => "go to the next match",
            Self::SearchPrev => "go to the previous match",
            Self::OpenEditor => "open this file in your editor",
            Self::EditExternally => "edit this text in your editor",
            Self::OpenFilePicker => "find a file in the repository",
            Self::OpenFigureGraph => "open the diagram under the cursor full screen",
            Self::SymbolLens => "find references to a symbol on this line (again for the next one)",
            Self::SymbolLensBack => {
                "find references to a symbol on this line (again for the previous one)"
            }
            Self::Blame => "blame this file: see who last changed each line",
            Self::ToggleBlame => "show or hide the blame column",
            Self::OlderVersion => "show this file's older version",
            Self::NewerVersion => "show this file's newer version",
            Self::FileHistory => "list this file's history",
            Self::SendFeedback => "send your comments to the waiting agent",
            Self::Help => "show the keys",
            Self::Palette => "search all commands",
            Self::Quit => "quit",
            Self::Back => "go back",
            Self::SetLanguage => "set the language this file highlights as",
            Self::NextTab => "switch to the next project",
            Self::PrevTab => "switch to the previous project",
            Self::AddProject => "add a project as a tab",
            Self::CloseTab => "close this project",
            Self::GoTab1 => "switch to project tab 1",
            Self::GoTab2 => "switch to project tab 2",
            Self::GoTab3 => "switch to project tab 3",
            Self::GoTab4 => "switch to project tab 4",
            Self::GoTab5 => "switch to project tab 5",
            Self::GoTab6 => "switch to project tab 6",
            Self::GoTab7 => "switch to project tab 7",
            Self::GoTab8 => "switch to project tab 8",
            Self::GoTab9 => "switch to project tab 9",
        }
    }

    pub(crate) const ALL: [Self; 151] = [
        Self::CenterCursor,
        Self::CursorTop,
        Self::CursorBottom,
        Self::ExpandContext,
        Self::CollapseContext,
        Self::ExpandWholeFile,
        Self::SwitchTheme,
        Self::ToggleBots,
        Self::SwitchDiffAlgorithm,
        Self::NextFunction,
        Self::PrevFunction,
        Self::DeleteComment,
        Self::DeleteAllComments,
        Self::ClaimComment,
        Self::ClaimAllComments,
        Self::OpenPrs,
        Self::PrFilterAll,
        Self::PrFilterReview,
        Self::PrFilterMine,
        Self::PrFilterInvolves,
        Self::PrFilterNoDrafts,
        Self::PrFilterPassing,
        Self::PrFilterLabel,
        Self::PrFilterAuthor,
        Self::PrFilterSearch,
        Self::CreatePr,
        Self::CommentsOverview,
        Self::OpenStats,
        Self::CommandOutput,
        Self::CycleSort,
        Self::SubmitReview,
        Self::MoveDown,
        Self::MoveUp,
        Self::MoveLeft,
        Self::MoveRight,
        Self::GoTop,
        Self::GoBottom,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::NextSection,
        Self::PrevSection,
        Self::NextFile,
        Self::PrevFile,
        Self::NextUnviewed,
        Self::UnviewAll,
        Self::CycleSidebarMode,
        Self::ToggleFold,
        Self::OpenAllFolds,
        Self::FoldAll,
        Self::FoldMore,
        Self::FoldLess,
        Self::ToggleSideBySide,
        Self::Stage,
        Self::Unstage,
        Self::StageAll,
        Self::UnstageAll,
        Self::Discard,
        Self::Refresh,
        Self::Open,
        Self::OpenReviewDiff,
        Self::OpenPrDiff,
        Self::DiffBase,
        Self::DiffLastCommit,
        Self::DiffBranch,
        Self::DiffCommit,
        Self::DiffWorkingTree,
        Self::OpenRuns,
        Self::CommitFlow,
        Self::CommitExtend,
        Self::CommitAmend,
        Self::CommitReword,
        Self::BranchCheckout,
        Self::BranchCreateCheckout,
        Self::BranchCreate,
        Self::BranchDelete,
        Self::OpenWorktrees,
        Self::WorktreeOpen,
        Self::WorktreeCreate,
        Self::WorktreeCheckout,
        Self::WorktreeRemove,
        Self::PrWorktree,
        Self::RequestReviewer,
        Self::LogView,
        Self::LogAllBranches,
        Self::Push,
        Self::PushSetUpstream,
        Self::Pull,
        Self::Fetch,
        Self::FetchAll,
        Self::StashPush,
        Self::StashPop,
        Self::ChangeNew,
        Self::ChangeEdit,
        Self::ChangeDescribe,
        Self::ChangeSquash,
        Self::ChangeAbandon,
        Self::ChangeUndo,
        Self::ChangeRedo,
        Self::NextHunk,
        Self::PrevHunk,
        Self::NextComment,
        Self::PrevComment,
        Self::HalfPageDown,
        Self::HalfPageUp,
        Self::FullPageDown,
        Self::FullPageUp,
        Self::Comment,
        Self::Suggest,
        Self::AddSuggestion,
        Self::VisualSelect,
        Self::Reply,
        Self::Resolve,
        Self::MarkViewed,
        Self::CopyFileFeedback,
        Self::CopyAllFeedback,
        Self::CopyUrl,
        Self::OpenUrl,
        Self::Yank,
        Self::Search,
        Self::SearchNext,
        Self::SearchPrev,
        Self::OpenEditor,
        Self::EditExternally,
        Self::OpenFilePicker,
        Self::OpenFigureGraph,
        Self::SymbolLens,
        Self::SymbolLensBack,
        Self::Blame,
        Self::ToggleBlame,
        Self::OlderVersion,
        Self::NewerVersion,
        Self::FileHistory,
        Self::SendFeedback,
        Self::Help,
        Self::Palette,
        Self::Quit,
        Self::Back,
        Self::SetLanguage,
        Self::NextTab,
        Self::PrevTab,
        Self::AddProject,
        Self::CloseTab,
        Self::GoTab1,
        Self::GoTab2,
        Self::GoTab3,
        Self::GoTab4,
        Self::GoTab5,
        Self::GoTab6,
        Self::GoTab7,
        Self::GoTab8,
        Self::GoTab9,
    ];

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }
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

const LOG_PREFIXES: &[(&str, TransientKind)] = &[("c", TransientKind::Change)];

const PRS_PREFIXES: &[(&str, TransientKind)] = &[("f", TransientKind::PrFilter)];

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
            Context::Diff => (DIFF_DEFAULTS, NO_PREFIXES, &keys.diff, "diff"),
            Context::Log => (LOG_DEFAULTS, LOG_PREFIXES, &keys.log, "log"),
            Context::CiLog => (CI_LOG_DEFAULTS, NO_PREFIXES, &keys.ci_log, "ci_log"),
            Context::Graph => (GRAPH_DEFAULTS, NO_PREFIXES, &keys.graph, "graph"),
            Context::Prs => (PRS_DEFAULTS, PRS_PREFIXES, &keys.prs, "prs"),
            Context::Pr => (PR_DEFAULTS, NO_PREFIXES, &keys.pr, "pr"),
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
