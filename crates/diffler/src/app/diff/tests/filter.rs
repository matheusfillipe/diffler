//! Tests for the file filter: what `f` hides from the sidebar, in every file layout.

use super::*;
use crate::config::FileLayout;

fn press(app: &mut App, keys: &str) {
    for c in keys.chars() {
        app.handle(key(c));
    }
}

fn comment_on(app: &mut App, file: &str) {
    let source = app.active_review_source();
    app.review.session_for_mut(&source).add_comment(
        Anchor {
            file: file.to_owned(),
            line: Some(1),
            line_end: None,
            on_old_side: false,
            line_text: None,
            on_file: false,
        },
        "reviewer",
        "why?",
    );
}

fn is_viewed(app: &App, path: &str) -> bool {
    let source = app.active_review_source();
    app.review.session_for(&source).viewed.contains_key(path)
}

fn lists(app: &App, name: &str) -> bool {
    tree_kinds(app).contains(&format!("file:{name}"))
}

#[test]
fn hiding_untracked_narrows_every_file_layout_until_show_all() {
    let fixture = standard_fixture();
    for layout in [FileLayout::Tree, FileLayout::Review, FileLayout::Kinds] {
        let mut app = diff_app_with_layout(&fixture, layout);
        assert!(lists(&app, "todo.md"), "{layout}: untracked todo.md listed");
        press(&mut app, "fu");
        assert!(!lists(&app, "todo.md"), "{layout}: fu hides todo.md");
        assert!(lists(&app, "ci.yml"), "{layout}: tracked files stay");
        let diff = app.diff.as_ref().unwrap();
        let order = diff.display_order(
            diff.model(&app.review),
            app.review.session_for(&diff.source),
        );
        assert_eq!(order.len(), 2, "{layout}: J/K and u step two files");
        press(&mut app, "fa");
        assert!(lists(&app, "todo.md"), "{layout}: fa shows it again");
    }
}

#[test]
fn hiding_the_open_file_moves_to_the_nearest_shown_one() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    select_file(&mut app, "todo.md");
    press(&mut app, "fu");
    // todo.md is last on screen, so we land on the file above it
    assert_eq!(selected_path(&app), "ci.yml");
}

#[test]
fn marking_a_file_viewed_while_viewed_files_are_hidden_moves_past_it() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    assert_eq!(selected_path(&app), "ci.yml");
    press(&mut app, "fvm");
    assert!(!lists(&app, "ci.yml"), "the viewed file leaves the sidebar");
    assert_eq!(selected_path(&app), "todo.md");
}

#[test]
fn only_commented_lists_the_files_with_open_comments() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    comment_on(&mut app, "src/lib.rs");
    press(&mut app, "fc");
    assert_eq!(tree_kinds(&app), ["dir", "file:lib.rs"]);
    assert_eq!(selected_path(&app), "src/lib.rs");
}

#[test]
fn hiding_the_open_file_prefers_the_next_shown_file_below() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    comment_on(&mut app, "src/lib.rs");
    comment_on(&mut app, "todo.md");
    assert_eq!(selected_path(&app), "ci.yml");
    press(&mut app, "fc");
    assert_eq!(
        selected_path(&app),
        "todo.md",
        "below wins over src/lib.rs above"
    );
}

#[test]
fn marking_a_folder_viewed_skips_the_files_the_filter_hides() {
    let fixture = standard_fixture();
    fixture.write("src/scratch.rs", "// notes\n");
    let mut app = diff_app(&fixture);
    press(&mut app, "fugg");
    assert_eq!(tree_kinds(&app)[0], "dir");
    press(&mut app, "m");
    assert!(is_viewed(&app, "src/lib.rs"));
    assert!(
        !is_viewed(&app, "src/scratch.rs"),
        "hidden untracked file stays unviewed"
    );
}

#[test]
fn next_unviewed_still_finds_files_when_the_open_one_is_hidden() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    select_file(&mut app, "src/lib.rs");
    app.diff.as_mut().unwrap().focus = Pane::List;
    // marking the folder hides lib.rs while the pane keeps it open
    press(&mut app, "fvggm");
    assert_eq!(selected_path(&app), "src/lib.rs");
    press(&mut app, "u");
    assert_ne!(selected_path(&app), "src/lib.rs");
}

#[test]
fn a_diff_opened_under_a_filter_starts_on_a_shown_file() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    assert_eq!(selected_path(&app), "ci.yml");
    press(&mut app, "mfv");
    app.open_working_tree_diff(None);
    assert_ne!(selected_path(&app), "ci.yml");
}

fn listed_comments(app: &App) -> usize {
    app.comment_rows()
        .iter()
        .filter(|row| matches!(row, CommentPaneRow::Item { .. }))
        .count()
}

fn screen(app: &mut App) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).expect("terminal");
    terminal
        .draw(|frame| crate::ui::draw(frame, app))
        .expect("draw");
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect()
}

#[test]
fn a_comment_list_with_every_comment_filtered_says_how_to_undo_it() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    comment_on(&mut app, "src/lib.rs");
    let source = app.active_review_source();
    let id = app.review.session_for(&source).comments[0].id.clone();
    app.review.session_for_mut(&source).resolve(&id);
    press(&mut app, "Cfr");
    assert_eq!(listed_comments(&app), 0);
    assert!(screen(&mut app).contains("every comment is filtered, f"));
}

#[test]
fn f_on_the_comment_list_hides_resolved_comments_until_show_all() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    comment_on(&mut app, "src/lib.rs");
    comment_on(&mut app, "todo.md");
    let source = app.active_review_source();
    let id = app.review.session_for(&source).comments[0].id.clone();
    app.review.session_for_mut(&source).resolve(&id);
    press(&mut app, "C");
    assert_eq!(app.diff.as_ref().unwrap().focus, Pane::Comments);
    assert_eq!(listed_comments(&app), 2);
    press(&mut app, "fr");
    assert_eq!(listed_comments(&app), 1, "fr hides the resolved one");
    assert!(
        screen(&mut app).contains("Comments (1)"),
        "the pane draws the rows the cursor indexes"
    );
    assert_eq!(
        app.sidebar_filter,
        FileFilter::default(),
        "the file filter stays"
    );
    press(&mut app, "fa");
    assert_eq!(listed_comments(&app), 2);
}

#[test]
fn resolving_under_hide_resolved_acts_next_on_the_comment_the_list_highlights() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    comment_on(&mut app, "src/lib.rs");
    comment_on(&mut app, "todo.md");
    press(&mut app, "Cfr");
    press(&mut app, "R");
    assert_eq!(listed_comments(&app), 1, "the resolved one leaves the list");
    press(&mut app, "R");
    let source = app.active_review_source();
    let session = app.review.session_for(&source);
    assert!(
        session
            .comments
            .iter()
            .all(|comment| comment.status == CommentStatus::Resolved),
        "the second R resolves the highlighted comment"
    );
}

#[test]
fn leaving_an_open_file_the_filter_hides_keeps_the_cursor_on_the_next_file() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    for file in ["src/lib.rs", "ci.yml", "todo.md"] {
        comment_on(&mut app, file);
    }
    press(&mut app, "fc");
    select_file(&mut app, "src/lib.rs");
    let source = app.active_review_source();
    let id = app.review.session_for(&source).comments[0].id.clone();
    app.review.session_for_mut(&source).resolve(&id);
    let diff = app.diff.as_mut().unwrap();
    diff.invalidate();
    diff.focus = Pane::List;
    press(&mut app, "j");
    let diff = app.diff.as_ref().unwrap();
    let rows = diff.sidebar_tree(&app.review);
    let cursor_file = rows
        .get(diff.tree_cursor)
        .and_then(crate::app::diff::sidebar::row_file_index);
    assert_eq!(cursor_file, Some(diff.selected));
    assert_ne!(selected_path(&app), "src/lib.rs");
}

#[test]
fn resolving_the_open_files_last_comment_keeps_its_row_under_commented_only() {
    let fixture = standard_fixture();
    let mut app = diff_app(&fixture);
    let open = {
        let diff = app.diff.as_ref().unwrap();
        diff.model(&app.review).files[diff.selected].path.clone()
    };
    comment_on(&mut app, &open);
    comment_on(&mut app, "todo.md");
    press(&mut app, "fc");
    let source = app.active_review_source();
    let id = app.review.session_for(&source).comments[0].id.clone();
    app.review.session_for_mut(&source).resolve(&id);
    let diff = app.diff.as_mut().unwrap();
    diff.invalidate();
    diff.ensure_rows(&app.review);
    let rows = diff.sidebar_tree(&app.review);
    let cursor_file = rows
        .get(diff.tree_cursor)
        .and_then(crate::app::diff::sidebar::row_file_index);
    assert_eq!(
        cursor_file,
        Some(diff.selected),
        "the sidebar cursor stays on the file the pane shows"
    );
}
