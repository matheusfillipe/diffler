//! Magit-style transient menus: a prefix key opens a menu whose keys are all
//! leaves. The model is plain data so resolution and the which-key layout stay
//! unit-testable; the app owns the live state and timer.

use crate::config::{KeyPress, KeysConfig, single_press};
use crate::keymap::{Action, render_chord};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransientEntry {
    pub key: KeyPress,
    pub action: Action,
    pub label: &'static str,
    /// What a filter toggle's key does pointed the other way.
    pub reversed_label: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransientGroup {
    pub heading: &'static str,
    pub entries: Vec<TransientEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transient {
    pub kind: TransientKind,
    pub groups: Vec<TransientGroup>,
}

/// Entries the which-key panel draws apart: the settings now in effect, the
/// ones this repo cannot use, and the ones it labels with their reversed label.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransientMarks {
    pub on: Vec<Action>,
    pub unavailable: Vec<Action>,
    pub reversed: Vec<Action>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransientResolve {
    Action(Action),
    /// The caller closes the transient and beeps, as neogit does.
    Unbound,
}

/// `(config key, chord, action, label)`; the override is
/// `[keys.<section>] <config key> = "<chord>"`.
type DefaultEntry = (&'static str, &'static str, Action, &'static str);

type DefaultGroup = (&'static str, &'static [DefaultEntry]);

const COMMIT_GROUPS: &[DefaultGroup] = &[(
    "Create",
    &[
        ("commit", "c", Action::CommitFlow, "Commit"),
        ("extend", "e", Action::CommitExtend, "Extend"),
        ("amend", "a", Action::CommitAmend, "Amend"),
        ("reword", "w", Action::CommitReword, "Reword"),
    ],
)];

const BRANCH_GROUPS: &[DefaultGroup] = &[(
    "Switch and create",
    &[
        ("checkout", "b", Action::BranchCheckout, "Checkout branch"),
        (
            "create_checkout",
            "c",
            Action::BranchCreateCheckout,
            "Create and checkout",
        ),
        ("create", "n", Action::BranchCreate, "Create"),
        ("delete", "D", Action::BranchDelete, "Delete"),
        ("prs", "p", Action::OpenPrs, "Pull requests"),
        ("pr_create", "P", Action::CreatePr, "Open a pull request"),
    ],
)];

const DIFF_GROUPS: &[DefaultGroup] = &[(
    "Diff the working tree against",
    &[
        ("base", "d", Action::DiffBase, "Base branch"),
        ("last_commit", "c", Action::DiffLastCommit, "Last commit"),
        ("branch", "b", Action::DiffBranch, "A branch"),
        ("commit", "s", Action::DiffCommit, "A commit from the log"),
        (
            "working",
            "w",
            Action::DiffWorkingTree,
            "HEAD (working tree)",
        ),
    ],
)];

const LOG_GROUPS: &[DefaultGroup] = &[(
    "Log",
    &[
        ("current", "l", Action::LogView, "Current branch"),
        ("all", "b", Action::LogAllBranches, "All branches"),
        ("file", "f", Action::FileHistory, "This file"),
    ],
)];

const PUSH_GROUPS: &[DefaultGroup] = &[(
    "Push to",
    &[
        ("push", "p", Action::Push, "Push"),
        (
            "set_upstream",
            "u",
            Action::PushSetUpstream,
            "Push and set upstream",
        ),
    ],
)];

const PULL_GROUPS: &[DefaultGroup] = &[("Pull from", &[("pull", "p", Action::Pull, "Pull")])];

const FETCH_GROUPS: &[DefaultGroup] = &[(
    "Fetch from",
    &[
        ("fetch", "f", Action::Fetch, "Fetch"),
        ("all", "a", Action::FetchAll, "Fetch all remotes"),
    ],
)];

const STASH_GROUPS: &[DefaultGroup] = &[(
    "Stash",
    &[
        ("push", "z", Action::StashPush, "Stash changes"),
        ("pop", "p", Action::StashPop, "Pop latest stash"),
    ],
)];

const WORKTREE_GROUPS: &[DefaultGroup] = &[(
    "Worktree",
    &[
        ("open", "w", Action::WorktreeOpen, "Open in a tab"),
        (
            "create",
            "c",
            Action::WorktreeCreate,
            "Create with a new branch",
        ),
        (
            "checkout",
            "b",
            Action::WorktreeCheckout,
            "Check out a branch",
        ),
        ("remove", "D", Action::WorktreeRemove, "Remove"),
        ("list", "l", Action::OpenWorktrees, "See the list"),
    ],
)];

const CHANGE_GROUPS: &[DefaultGroup] = &[
    (
        "Change",
        &[
            ("new", "n", Action::ChangeNew, "New change on top"),
            ("edit", "e", Action::ChangeEdit, "Edit this change"),
            (
                "describe",
                "d",
                Action::ChangeDescribe,
                "Describe this change",
            ),
            (
                "squash",
                "s",
                Action::ChangeSquash,
                "Squash into its parent",
            ),
            ("abandon", "a", Action::ChangeAbandon, "Abandon this change"),
        ],
    ),
    (
        "Operation log",
        &[
            ("undo", "u", Action::ChangeUndo, "Undo the last operation"),
            (
                "redo",
                "U",
                Action::ChangeRedo,
                "Redo the last undone operation",
            ),
        ],
    ),
];

/// Every filter menu's `!` row, which marks it as a filter menu.
const REVERSE: DefaultEntry = (
    "reverse",
    "!",
    Action::FilterReverse,
    "Reverse the next key",
);

/// The label of each filter toggle pointed the other way, after `!` or while
/// it is on that way.
const REVERSED_LABELS: &[(Action, &str)] = &[
    (Action::PrFilterNoDrafts, "Show only drafts"),
    (Action::FileFilterUntracked, "Show only untracked"),
    (Action::FileFilterViewed, "Show only viewed"),
    (Action::FileFilterCommented, "Hide commented"),
    (Action::ToggleBots, "Show only bots"),
    (Action::CommentFilterResolved, "Show only resolved"),
    (Action::LogFilterMine, "Hide mine"),
    (Action::LogFilterMerges, "Show only merges"),
    (Action::RunFilterFailed, "Hide failed"),
    (Action::RunFilterBranch, "Hide this branch"),
];

/// The presets swap one for another; the toggles narrow whichever is on.
const PR_FILTER_GROUPS: &[DefaultGroup] = &[
    (
        "Preset",
        &[
            ("all", "a", Action::PrFilterAll, "Show all open"),
            ("review", "r", Action::PrFilterReview, "Show ones to review"),
            ("mine", "m", Action::PrFilterMine, "Show mine"),
            (
                "involves",
                "i",
                Action::PrFilterInvolves,
                "Show ones involving me",
            ),
        ],
    ),
    (
        "Narrow",
        &[
            ("no_drafts", "d", Action::PrFilterNoDrafts, "Hide drafts"),
            (
                "passing",
                "k",
                Action::PrFilterPassing,
                "Require passing checks",
            ),
            ("label", "l", Action::PrFilterLabel, "Pick a label…"),
            ("author", "u", Action::PrFilterAuthor, "Pick an author…"),
            REVERSE,
        ],
    ),
    (
        "Search",
        &[("search", "/", Action::PrFilterSearch, "Edit search…")],
    ),
];

/// Each toggle narrows the sidebar on its own; show all clears them.
const FILE_FILTER_GROUPS: &[DefaultGroup] = &[(
    "Files",
    &[
        ("all", "a", Action::FileFilterAll, "Show all"),
        (
            "untracked",
            "u",
            Action::FileFilterUntracked,
            "Hide untracked",
        ),
        ("viewed", "v", Action::FileFilterViewed, "Hide viewed"),
        (
            "commented",
            "c",
            Action::FileFilterCommented,
            "Show only commented",
        ),
        REVERSE,
    ],
)];

/// Each toggle narrows the comment list on its own; show all clears them.
const COMMENT_FILTER_GROUPS: &[DefaultGroup] = &[(
    "Comments",
    &[
        ("all", "a", Action::CommentFilterAll, "Show all"),
        ("bots", "b", Action::ToggleBots, "Hide bots"),
        (
            "resolved",
            "r",
            Action::CommentFilterResolved,
            "Hide resolved",
        ),
        REVERSE,
    ],
)];

const LOG_FILTER_GROUPS: &[DefaultGroup] = &[(
    "Commits",
    &[
        ("all", "a", Action::LogFilterAll, "Show all"),
        ("mine", "m", Action::LogFilterMine, "Show only mine"),
        ("merges", "M", Action::LogFilterMerges, "Hide merges"),
        REVERSE,
    ],
)];

const RUN_FILTER_GROUPS: &[DefaultGroup] = &[(
    "Runs",
    &[
        ("all", "a", Action::RunFilterAll, "Show all"),
        ("failed", "x", Action::RunFilterFailed, "Show only failed"),
        (
            "branch",
            "b",
            Action::RunFilterBranch,
            "Show only this branch",
        ),
        REVERSE,
    ],
)];

/// One line per menu: its kind, its `[keys.<name>]` section, its title and its rows.
macro_rules! menus {
    ($($kind:ident => $name:literal, $title:literal, $groups:ident;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum TransientKind {
            $($kind,)*
        }

        impl TransientKind {
            pub const ALL: [Self; [$(stringify!($kind)),*].len()] = [$(Self::$kind,)*];

            /// The `[keys.<section>]` table that overrides this transient's sub-keys.
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$kind => $name,)*
                }
            }

            pub fn title(self) -> &'static str {
                match self {
                    $(Self::$kind => $title,)*
                }
            }

            fn default_groups(self) -> &'static [DefaultGroup] {
                match self {
                    $(Self::$kind => $groups,)*
                }
            }
        }
    };
}

impl TransientKind {
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    pub fn is_filter(self) -> bool {
        self.owns(Action::FilterReverse)
    }

    /// The filter menu whose row runs `action`.
    pub fn filter_menu_of(action: Action) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.is_filter() && kind.owns(action))
    }

    /// Whether one of this menu's rows runs `action`.
    pub fn owns(self, action: Action) -> bool {
        self.default_groups()
            .iter()
            .flat_map(|(_, entries)| entries.iter())
            .any(|(_, _, entry, _)| *entry == action)
    }
}

// We name these menus `diff_menu`, `log_menu` and `worktree_menu` because
// `[keys.diff]`, `[keys.log]` and `[keys.worktrees]` are already screen tables.
menus! {
    Commit => "commit", "Commit", COMMIT_GROUPS;
    Branch => "branch", "Branch", BRANCH_GROUPS;
    Diff => "diff_menu", "Diff against", DIFF_GROUPS;
    Log => "log_menu", "Log", LOG_GROUPS;
    Push => "push", "Push", PUSH_GROUPS;
    Pull => "pull", "Pull", PULL_GROUPS;
    Fetch => "fetch", "Fetch", FETCH_GROUPS;
    Stash => "stash", "Stash", STASH_GROUPS;
    Change => "change", "Change", CHANGE_GROUPS;
    Worktree => "worktree_menu", "Worktree", WORKTREE_GROUPS;
    PrFilter => "pr_filter", "Filter pull requests", PR_FILTER_GROUPS;
    FileFilter => "file_filter", "Filter files", FILE_FILTER_GROUPS;
    CommentFilter => "comment_filter", "Filter comments", COMMENT_FILTER_GROUPS;
    LogFilter => "log_filter", "Filter commits", LOG_FILTER_GROUPS;
    RunFilter => "run_filter", "Filter CI runs", RUN_FILTER_GROUPS;
}

impl Transient {
    /// Applies `[keys.<section>]` overrides; a bad chord or a clash warns and
    /// falls back to the default.
    pub fn build(kind: TransientKind, keys: &KeysConfig) -> (Self, Vec<String>) {
        let section = kind.name();
        let overrides = keys.menu(kind);
        let mut warnings = Vec::new();
        let mut groups = Vec::new();
        for (heading, entries) in kind.default_groups() {
            let mut built = Vec::new();
            for (config_key, default_chord, action, label) in *entries {
                // a default that fails to parse vanishes; defaults_are_conflict_free guards it
                let Some(default_key) = single_press(default_chord) else {
                    continue;
                };
                let key = match overrides
                    .and_then(|overrides| overrides.get(*config_key))
                    .map(|chord| (chord, single_press(chord)))
                {
                    None => default_key,
                    Some((_, Some(key))) => key,
                    Some((chord, None)) => {
                        warnings.push(format!(
                            "[keys.{section}] {config_key}: chord {chord:?} must be a single key; using default"
                        ));
                        default_key
                    }
                };
                built.push(TransientEntry {
                    key,
                    action: *action,
                    label,
                    reversed_label: REVERSED_LABELS
                        .iter()
                        .find(|(reversible, _)| reversible == action)
                        .map(|(_, reversed)| *reversed),
                });
            }
            groups.push(TransientGroup {
                heading,
                entries: built,
            });
        }
        let mut transient = Self { kind, groups };
        warnings.extend(transient.resolve_conflicts(section));
        (transient, warnings)
    }

    /// A later entry on a taken chord falls back to its default when that is
    /// free, else drops; each clash warns.
    fn resolve_conflicts(&mut self, section: &str) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut seen: Vec<KeyPress> = Vec::new();
        for group in &mut self.groups {
            for entry in &mut group.entries {
                if seen.contains(&entry.key) {
                    let clashing = render_chord(std::slice::from_ref(&entry.key));
                    let default = entry
                        .action
                        .name()
                        .pipe_default_key(self.kind)
                        .filter(|key| !seen.contains(key));
                    match default {
                        Some(default_key) => {
                            warnings.push(format!(
                                "[keys.{section}] {} clashes on {clashing}; using its default",
                                entry.action.name()
                            ));
                            entry.key = default_key;
                            seen.push(entry.key.clone());
                        }
                        None => {
                            warnings.push(format!(
                                "[keys.{section}] {} clashes on {clashing}; binding dropped",
                                entry.action.name()
                            ));
                        }
                    }
                } else {
                    seen.push(entry.key.clone());
                }
            }
        }
        warnings
    }

    pub fn resolve(&self, press: &KeyPress) -> TransientResolve {
        for group in &self.groups {
            for entry in &group.entries {
                if entry.key == *press {
                    return TransientResolve::Action(entry.action);
                }
            }
        }
        TransientResolve::Unbound
    }

    pub fn flat_entries(&self) -> impl Iterator<Item = (String, &TransientEntry)> + '_ {
        self.groups.iter().flat_map(|group| {
            group
                .entries
                .iter()
                .map(|entry| (render_chord(std::slice::from_ref(&entry.key)), entry))
        })
    }
}

trait DefaultKeyLookup {
    fn pipe_default_key(self, kind: TransientKind) -> Option<KeyPress>;
}

impl DefaultKeyLookup for &str {
    fn pipe_default_key(self, kind: TransientKind) -> Option<KeyPress> {
        for (_, entries) in kind.default_groups() {
            for (_, chord, action, _) in *entries {
                if action.name() == self {
                    return single_press(chord);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(chord: &str) -> KeyPress {
        single_press(chord).expect("single press")
    }

    fn commit_override(keys: &mut KeysConfig, chord: &str) {
        keys.menus
            .entry("commit".to_owned())
            .or_default()
            .insert("amend".to_owned(), chord.to_owned());
    }

    fn transient(kind: TransientKind) -> Transient {
        let (transient, warnings) = Transient::build(kind, &KeysConfig::default());
        assert!(
            warnings.is_empty(),
            "default transient warned: {warnings:?}"
        );
        transient
    }

    #[test]
    fn commit_transient_resolves_its_leaves() {
        let commit = transient(TransientKind::Commit);
        assert_eq!(
            commit.resolve(&press("c")),
            TransientResolve::Action(Action::CommitFlow)
        );
        assert_eq!(
            commit.resolve(&press("a")),
            TransientResolve::Action(Action::CommitAmend)
        );
        assert_eq!(
            commit.resolve(&press("e")),
            TransientResolve::Action(Action::CommitExtend)
        );
        assert_eq!(
            commit.resolve(&press("w")),
            TransientResolve::Action(Action::CommitReword)
        );
        assert_eq!(commit.resolve(&press("z")), TransientResolve::Unbound);
    }

    #[test]
    fn branch_transient_resolves_its_leaves() {
        let branch = transient(TransientKind::Branch);
        assert_eq!(
            branch.resolve(&press("b")),
            TransientResolve::Action(Action::BranchCheckout)
        );
        assert_eq!(
            branch.resolve(&press("c")),
            TransientResolve::Action(Action::BranchCreateCheckout)
        );
        assert_eq!(
            branch.resolve(&press("n")),
            TransientResolve::Action(Action::BranchCreate)
        );
        assert_eq!(
            branch.resolve(&press("D")),
            TransientResolve::Action(Action::BranchDelete)
        );
    }

    #[test]
    fn diff_transient_resolves_its_leaves() {
        let diff = transient(TransientKind::Diff);
        assert_eq!(
            diff.resolve(&press("d")),
            TransientResolve::Action(Action::DiffBase)
        );
        assert_eq!(
            diff.resolve(&press("c")),
            TransientResolve::Action(Action::DiffLastCommit)
        );
        assert_eq!(
            diff.resolve(&press("b")),
            TransientResolve::Action(Action::DiffBranch)
        );
        assert_eq!(
            diff.resolve(&press("s")),
            TransientResolve::Action(Action::DiffCommit)
        );
        assert_eq!(
            diff.resolve(&press("w")),
            TransientResolve::Action(Action::DiffWorkingTree)
        );
    }

    #[test]
    fn log_transient_resolves_to_the_log_view() {
        let log = transient(TransientKind::Log);
        assert_eq!(
            log.resolve(&press("l")),
            TransientResolve::Action(Action::LogView)
        );
    }

    #[test]
    fn push_transient_resolves_its_leaves() {
        let push = transient(TransientKind::Push);
        assert_eq!(
            push.resolve(&press("p")),
            TransientResolve::Action(Action::Push)
        );
        assert_eq!(
            push.resolve(&press("u")),
            TransientResolve::Action(Action::PushSetUpstream)
        );
        assert_eq!(push.resolve(&press("z")), TransientResolve::Unbound);
    }

    #[test]
    fn pull_transient_resolves_its_leaf() {
        let pull = transient(TransientKind::Pull);
        assert_eq!(
            pull.resolve(&press("p")),
            TransientResolve::Action(Action::Pull)
        );
    }

    #[test]
    fn fetch_transient_resolves_its_leaves() {
        let fetch = transient(TransientKind::Fetch);
        assert_eq!(
            fetch.resolve(&press("f")),
            TransientResolve::Action(Action::Fetch)
        );
        assert_eq!(
            fetch.resolve(&press("a")),
            TransientResolve::Action(Action::FetchAll)
        );
    }

    #[test]
    fn stash_transient_resolves_its_leaves() {
        let stash = transient(TransientKind::Stash);
        assert_eq!(
            stash.resolve(&press("z")),
            TransientResolve::Action(Action::StashPush)
        );
        assert_eq!(
            stash.resolve(&press("p")),
            TransientResolve::Action(Action::StashPop)
        );
        assert_eq!(stash.resolve(&press("x")), TransientResolve::Unbound);
    }

    #[test]
    fn change_transient_resolves_its_leaves() {
        let change = transient(TransientKind::Change);
        for (key, action) in [
            ("n", Action::ChangeNew),
            ("e", Action::ChangeEdit),
            ("d", Action::ChangeDescribe),
            ("s", Action::ChangeSquash),
            ("a", Action::ChangeAbandon),
            ("u", Action::ChangeUndo),
            ("U", Action::ChangeRedo),
        ] {
            assert_eq!(
                change.resolve(&press(key)),
                TransientResolve::Action(action)
            );
        }
    }

    #[test]
    fn defaults_are_conflict_free_per_transient() {
        for kind in TransientKind::ALL {
            let (_, warnings) = Transient::build(kind, &KeysConfig::default());
            assert!(
                warnings.is_empty(),
                "{kind:?} defaults warned: {warnings:?}"
            );
        }
    }

    #[test]
    fn override_remaps_a_sub_key() {
        let mut keys = KeysConfig::default();
        commit_override(&mut keys, "m");
        let (commit, warnings) = Transient::build(TransientKind::Commit, &keys);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            commit.resolve(&press("m")),
            TransientResolve::Action(Action::CommitAmend)
        );
        assert_eq!(commit.resolve(&press("a")), TransientResolve::Unbound);
    }

    #[test]
    fn clashing_override_warns_and_falls_back_to_the_default() {
        let mut keys = KeysConfig::default();
        commit_override(&mut keys, "c");
        let (commit, warnings) = Transient::build(TransientKind::Commit, &keys);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("amend"), "{warnings:?}");
        assert!(warnings[0].contains("[keys.commit]"), "{warnings:?}");
        assert_eq!(
            commit.resolve(&press("c")),
            TransientResolve::Action(Action::CommitFlow)
        );
        assert_eq!(
            commit.resolve(&press("a")),
            TransientResolve::Action(Action::CommitAmend)
        );
    }

    #[test]
    fn flat_entries_lists_every_leaf() {
        let commit = transient(TransientKind::Commit);
        let labels: Vec<&str> = commit
            .flat_entries()
            .map(|(_, entry)| entry.label)
            .collect();
        assert_eq!(labels, vec!["Commit", "Extend", "Amend", "Reword"]);
    }
}
