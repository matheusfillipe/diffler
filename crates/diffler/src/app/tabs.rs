//! The project-tab side of one app: the tab row, the tab requests it passes to
//! the workspace, and the add-project picker.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent};
use unicode_width::UnicodeWidthStr;

use super::fuzzy::{FuzzyKey, FuzzyList, name_haystack, selected};
use super::{App, Flow, Modal};
use crate::keymap::Action;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TabStrip {
    pub names: Vec<String>,
    pub active: usize,
    /// The repository behind the active tab, when that tab is a linked worktree.
    pub active_repo: Option<String>,
}

/// The words after the add-project key at the tab row's right edge.
pub const ADD_HINT: &str = " add project ";

/// We shorten a tab's name to at least this many columns, then show only its number.
const MIN_NAME: usize = 6;

/// What the tab row draws in its width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabRow {
    pub labels: Vec<String>,
    /// Whether the add hint fits after the labels.
    pub hint: bool,
}

impl TabStrip {
    pub(crate) fn label(index: usize, name: &str) -> String {
        if name.is_empty() {
            format!(" {} ", index + 1)
        } else {
            format!(" {} {name} ", index + 1)
        }
    }

    /// The row drawn in `width` columns, keeping `reserve` columns free for
    /// the add hint when it can. Names shorten together first; when even short
    /// names overflow, the other tabs drop to their numbers, and last the
    /// active one does too.
    pub fn row(&self, width: u16, reserve: u16) -> TabRow {
        let labels = self.labels(width, reserve);
        let used: usize = labels.iter().map(|label| label.width() + 1).sum();
        TabRow {
            labels,
            hint: used + usize::from(reserve) <= usize::from(width),
        }
    }

    fn labels(&self, width: u16, reserve: u16) -> Vec<String> {
        let fits = |labels: &[String], room: usize| {
            labels.iter().map(|label| label.width() + 1).sum::<usize>() <= room
        };
        let build = |name_of: &dyn Fn(usize, &str) -> String| -> Vec<String> {
            self.names
                .iter()
                .enumerate()
                .map(|(index, name)| Self::label(index, &name_of(index, name)))
                .collect()
        };
        if let Some(repo) = &self.active_repo {
            let labels = build(&|index, name| {
                if index == self.active {
                    format!("{repo}/{name}")
                } else {
                    name.to_owned()
                }
            });
            if fits(&labels, usize::from(width.saturating_sub(reserve))) {
                return labels;
            }
        }
        let longest = self
            .names
            .iter()
            .map(|name| name.width())
            .max()
            .unwrap_or(0);
        for room in [
            usize::from(width.saturating_sub(reserve)),
            usize::from(width),
        ] {
            for cap in (MIN_NAME..=longest.max(MIN_NAME)).rev() {
                let labels = build(&|_, name| crate::text::elide(name, cap));
                if fits(&labels, room) {
                    return labels;
                }
            }
            let numbers = build(&|_, _| String::new());
            let spare = room.saturating_sub(numbers.iter().map(|l| l.width() + 1).sum());
            if spare > MIN_NAME {
                return build(&|index, name| {
                    if index == self.active {
                        crate::text::elide(name, spare - 1)
                    } else {
                        String::new()
                    }
                });
            }
        }
        build(&|_, _| String::new())
    }

    /// The tab request for a click on column `col`. The add hint sits at the
    /// right edge, `add_width` columns long, and counts only while the labels
    /// leave it room.
    pub fn hit(&self, col: u16, width: u16, add_width: u16) -> Option<TabOp> {
        let row = self.row(width, add_width);
        let mut start = 0u16;
        for (index, label) in row.labels.iter().enumerate() {
            let label = u16::try_from(label.width()).unwrap_or(u16::MAX);
            if col >= start && col < start.saturating_add(label) {
                return Some(TabOp::Go(index));
            }
            // one blank column separates two labels
            start = start.saturating_add(label).saturating_add(1);
        }
        (add_width > 0 && row.hint && col >= width.saturating_sub(add_width)).then_some(TabOp::Pick)
    }
}

/// A request only the workspace holding the tabs can carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabOp {
    Next,
    Prev,
    /// Tab number `n`, counted from 0.
    Go(usize),
    Close,
    Pick,
    Open(PathBuf),
    /// Close the tab showing a folder that just went away.
    Drop(PathBuf),
}

pub fn tab_op(action: Action) -> Option<TabOp> {
    let op = match action {
        Action::NextTab => TabOp::Next,
        Action::PrevTab => TabOp::Prev,
        Action::AddProject => TabOp::Pick,
        Action::CloseTab => TabOp::Close,
        Action::GoTab1 => TabOp::Go(0),
        Action::GoTab2 => TabOp::Go(1),
        Action::GoTab3 => TabOp::Go(2),
        Action::GoTab4 => TabOp::Go(3),
        Action::GoTab5 => TabOp::Go(4),
        Action::GoTab6 => TabOp::Go(5),
        Action::GoTab7 => TabOp::Go(6),
        Action::GoTab8 => TabOp::Go(7),
        Action::GoTab9 => TabOp::Go(8),
        _ => return None,
    };
    Some(op)
}

impl App {
    /// Hand a tab action to the workspace. Closing waits until no draft or
    /// dialog is open, since it would take the unsaved text with the tab.
    pub(crate) fn request_tab(&mut self, action: Action) {
        let Some(op) = tab_op(action) else {
            return;
        };
        if op == TabOp::Close && self.busy_typing() {
            self.info("finish or cancel the draft before closing the tab");
            return;
        }
        self.pending_tab = Some(op);
    }

    /// Open the add-project picker over `nearby`, the repositories next to
    /// the ones already open.
    pub fn open_project_picker(&mut self, nearby: Vec<String>) {
        let mut list = FuzzyList::default();
        list.rerank(&name_haystack(&nearby));
        self.modal = Some(Modal::AddProject {
            entries: nearby.clone(),
            nearby,
            list,
        });
    }

    pub(super) fn handle_add_project_key(&mut self, key: &KeyEvent) -> Flow {
        let Some(Modal::AddProject {
            nearby,
            entries,
            list,
        }) = self.modal.as_mut()
        else {
            return Flow::Continue;
        };
        if matches!(key.code, KeyCode::Tab) {
            if let Some(entry) = selected(list, entries) {
                list.query = format!("{}/", entry.trim_end_matches('/'));
                list.cursor = list.query.chars().count();
                list.selected = 0;
                *entries = project_entries(&list.query, nearby);
                list.rerank(&name_haystack(entries));
            }
            return Flow::Continue;
        }
        match list.feed(key) {
            FuzzyKey::Submit => {
                let chosen = selected(list, entries)
                    .cloned()
                    .unwrap_or_else(|| list.query.clone());
                if !chosen.trim().is_empty() {
                    self.modal = None;
                    self.pending_tab = Some(TabOp::Open(expand_home(chosen.trim())));
                }
            }
            FuzzyKey::Cancel => self.modal = None,
            FuzzyKey::Edited => {
                *entries = project_entries(&list.query, nearby);
                list.rerank(&name_haystack(entries));
            }
            FuzzyKey::Consumed | FuzzyKey::Other => {}
        }
        Flow::Continue
    }
}

/// What the picker lists for `query`: the folders inside the typed path's
/// parent when the query is a path, else the nearby repositories.
fn project_entries(query: &str, nearby: &[String]) -> Vec<String> {
    if !looks_like_path(query) {
        return nearby.to_vec();
    }
    // a bare `~`, `.` or `..` names a folder to list, the way its `/` form does
    let query = &if matches!(query, "~" | "." | "..") {
        format!("{query}/")
    } else {
        query.to_owned()
    };
    let typed = expand_home(query);
    let (dir, prefix) = if query.ends_with(std::path::is_separator) {
        (typed.as_path(), String::new())
    } else {
        (
            typed.parent().unwrap_or_else(|| Path::new("/")),
            typed
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default(),
        )
    };
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let shown_dir = query
        .rfind(std::path::is_separator)
        .map_or_else(String::new, |at| query[..=at].to_owned());
    let mut folders: Vec<String> = read
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.') || prefix.starts_with('.'))
        .filter(|name| name.to_lowercase().starts_with(&prefix))
        .map(|name| format!("{shown_dir}{name}"))
        .collect();
    folders.sort();
    folders
}

fn looks_like_path(query: &str) -> bool {
    query.starts_with(['/', '~', '.']) || Path::new(query).is_absolute()
}

/// `~` for the home folder, the way a shell prompt shows it.
pub fn home_relative(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// Whether two spellings name the same folder. Windows hands us `C:/a` from
/// git, `C:\a` from a join and `\\?\C:\a` from canonicalize, and a removed
/// worktree no longer exists to canonicalize, so we compare the text.
pub fn same_folder(a: &Path, b: &Path) -> bool {
    folder_key(a) == folder_key(b)
}

/// The spelling [`same_folder`] compares.
pub fn folder_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = match text.strip_prefix("//?/UNC/") {
        Some(share) => format!("//{share}"),
        None => text.strip_prefix("//?/").unwrap_or(&text).to_owned(),
    };
    text.strip_suffix('/').unwrap_or(&text).to_owned()
}

pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

/// The git repositories beside each of `roots`, the ones not already open,
/// shown with `~` for the home directory.
pub fn nearby_repos(roots: &[PathBuf]) -> Vec<String> {
    let mut found: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| root.parent())
        .filter_map(|parent| std::fs::read_dir(parent).ok())
        .flat_map(|read| read.filter_map(Result::ok).map(|entry| entry.path()))
        .filter(|path| path.join(".git").exists() && !roots.contains(path))
        .collect();
    found.sort();
    found.dedup();
    found.iter().map(|path| home_relative(path)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_windows_spelling_of_a_folder_is_the_same_folder() {
        let git = Path::new("C:/work/widgets-feat");
        for other in [
            r"C:\work\widgets-feat",
            r"\\?\C:\work\widgets-feat",
            "C:/work/widgets-feat/",
        ] {
            assert!(same_folder(git, Path::new(other)), "{other}");
        }
        assert!(same_folder(
            Path::new("//server/share/wt"),
            Path::new(r"\\?\UNC\server\share\wt")
        ));
        assert!(!same_folder(git, Path::new("C:/work/widgets")));
    }

    #[test]
    fn a_typed_path_lists_the_folders_it_could_complete_to() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["api", "apollo", "web", ".hidden"] {
            std::fs::create_dir(dir.path().join(name)).expect("folder");
        }
        std::fs::write(dir.path().join("apex.txt"), "").expect("file");
        let root = dir.path().display().to_string();
        assert_eq!(
            project_entries(&format!("{root}/ap"), &[]),
            [format!("{root}/api"), format!("{root}/apollo")],
            "folders only, by prefix"
        );
        assert_eq!(
            project_entries(&format!("{root}/"), &[]).len(),
            3,
            "a trailing slash lists the folder, hidden ones left out"
        );
    }

    #[test]
    fn a_click_on_the_tab_row_picks_the_tab_or_the_add_hint() {
        let strip = TabStrip {
            names: vec!["api".to_owned(), "web".to_owned()],
            active: 0,
            active_repo: None,
        };
        assert_eq!(
            strip.hit(1, 80, 18),
            Some(TabOp::Go(0)),
            "inside \" 1 api \""
        );
        assert_eq!(strip.hit(7, 80, 18), None, "the gap between labels");
        assert_eq!(
            strip.hit(9, 80, 18),
            Some(TabOp::Go(1)),
            "inside \" 2 web \""
        );
        assert_eq!(strip.hit(70, 80, 18), Some(TabOp::Pick), "the add hint");
        assert_eq!(strip.hit(40, 80, 18), None, "empty row");
    }

    #[test]
    fn a_crowded_tab_row_shortens_names_then_falls_back_to_numbers() {
        let strip = TabStrip {
            names: (1..=6)
                .map(|n| format!("backend-graceful-shutdown-{n}"))
                .collect(),
            active: 5,
            active_repo: None,
        };
        let row = |width| strip.labels(width, 18).concat();
        assert_eq!(
            strip.labels(400, 18)[0],
            " 1 backend-graceful-shutdown-1 ",
            "a wide row keeps every name"
        );
        let shortened = strip.labels(120, 18);
        assert!(
            shortened.iter().all(|label| label.contains('…')),
            "{shortened:?}"
        );
        let numbers = strip.labels(60, 18);
        assert_eq!(numbers[0], " 1 ", "{numbers:?}");
        assert!(
            numbers[5].starts_with(" 6 backend"),
            "the active tab keeps its name"
        );
        assert_eq!(strip.labels(20, 18).concat(), " 1  2  3  4  5  6 ");
        for width in [60u16, 120, 400] {
            assert!(
                row(width).width() + strip.names.len() <= usize::from(width),
                "{width}: {}",
                row(width)
            );
        }
    }

    #[test]
    fn the_active_tab_shows_its_repository_while_every_name_fits() {
        let mut strip = TabStrip {
            names: vec!["backend".to_owned(), "login".to_owned()],
            active: 1,
            active_repo: Some("backend".to_owned()),
        };
        assert_eq!(strip.labels(48, 18), [" 1 backend ", " 2 backend/login "]);
        assert_eq!(strip.labels(47, 18), [" 1 backend ", " 2 login "]);
        strip.active = 0;
        strip.active_repo = None;
        assert_eq!(strip.labels(48, 18), [" 1 backend ", " 2 login "]);
    }

    #[test]
    fn a_click_lands_on_the_shortened_label_drawn_there() {
        let strip = TabStrip {
            names: (0..8).map(|n| format!("project-{n}")).collect(),
            active: 0,
            active_repo: None,
        };
        let labels = strip.labels(80, 18);
        let start_of_last: usize = labels[..7].iter().map(|label| label.width() + 1).sum();
        let col = u16::try_from(start_of_last + 1).expect("fits");
        assert_eq!(strip.hit(col, 80, 18), Some(TabOp::Go(7)));
    }

    #[test]
    fn a_bare_tilde_lists_the_home_folder() {
        let listed = project_entries("~", &[]);
        assert!(
            listed.iter().all(|entry| entry.starts_with("~/")),
            "{listed:?}"
        );
    }

    #[test]
    fn a_name_lists_the_nearby_repositories() {
        let nearby = vec!["~/projects/api".to_owned()];
        assert_eq!(project_entries("ap", &nearby), nearby);
    }

    #[test]
    fn nearby_repositories_are_the_open_ones_siblings_with_git() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["open", "sibling", "plain"] {
            std::fs::create_dir(dir.path().join(name)).expect("folder");
        }
        std::fs::create_dir(dir.path().join("open/.git")).expect("git");
        std::fs::create_dir(dir.path().join("sibling/.git")).expect("git");
        let found = nearby_repos(&[dir.path().join("open")]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].ends_with("sibling"));
    }
}
