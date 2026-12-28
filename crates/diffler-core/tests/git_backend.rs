mod common;

use std::fmt::Write as _;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::Fixture;
use diffler_core::classify::Kind;
use diffler_core::diffalgo::DiffSettings;
use diffler_core::git::GitVcs;
use diffler_core::model::{FileStatus, LineKind};
use diffler_core::vcs::{ChangeOp, JJ_ONLY, NetworkOp, Vcs, VcsError, WorktreeOp};

// helper fns run outside #[test] fns, where clippy's test allowances don't reach
#[allow(clippy::expect_used)]
fn vcs(fx: &Fixture) -> GitVcs {
    GitVcs::open(fx.root()).expect("open")
}

#[allow(clippy::expect_used)]
fn head_oid(fx: &Fixture) -> String {
    fx.repo
        .head()
        .expect("head")
        .peel_to_commit()
        .expect("commit")
        .id()
        .to_string()
}

#[test]
fn git_dir_resolves_to_the_dot_git_directory() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    let dir = vcs(&fx).git_dir().expect("git dir");
    assert_eq!(
        dir.canonicalize().expect("canonicalize"),
        fx.root().join(".git").canonicalize().expect("canonicalize")
    );
}

#[test]
fn git_dir_in_a_linked_worktree_resolves_the_gitlink() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    let wt_dir = tempfile::tempdir().expect("tempdir");
    let wt = wt_dir.path().join("wt");
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(fx.root())
        .arg("worktree")
        .arg("add")
        .arg(&wt)
        .output()
        .expect("git worktree add");
    assert!(
        output.status.success(),
        "worktree add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(wt.join(".git").is_file(), "worktree .git is a gitlink file");

    let v = GitVcs::open(&wt).expect("open worktree");
    let dir = v.git_dir().expect("git dir");
    assert!(dir.is_dir(), "resolved gitdir exists: {}", dir.display());
    let expected = fx.root().join(".git/worktrees/wt");
    assert_eq!(
        dir.canonicalize().expect("canonicalize"),
        expected.canonicalize().expect("canonicalize")
    );
}

#[test]
fn context_lines_shrink_hunk_context() {
    let fx = Fixture::new();
    let mut base = String::new();
    for i in 1..=20 {
        writeln!(base, "line {i}").expect("write");
    }
    fx.write("a.txt", &base);
    fx.commit_all("base");
    fx.write("a.txt", &base.replace("line 10\n", "LINE TEN\n"));

    let context = |lines: u32| -> usize {
        let v = GitVcs::open_with_settings(fx.root(), &DiffSettings::with_context(lines))
            .expect("open");
        let model = v.working_tree_diff().expect("diff");
        model.files[0].hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Context)
            .count()
    };
    assert_eq!(context(3), 6, "git default: three lines each side");
    assert_eq!(context(1), 2, "context_lines=1 keeps one line each side");
}

#[test]
fn rehunk_file_expands_context_from_the_files_own_text() {
    let fx = Fixture::new();
    let mut base = String::new();
    for i in 1..=40 {
        writeln!(base, "line {i}").expect("write");
    }
    fx.write("a.txt", &base);
    fx.commit_all("base");
    fx.write("a.txt", &base.replace("line 20\n", "LINE TWENTY\n"));

    let model = vcs(&fx).working_tree_diff().expect("diff");
    let file = &model.files[0];
    let context_of = |hunks: &[diffler_core::model::Hunk]| -> usize {
        hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == LineKind::Context)
            .count()
    };

    let default = context_of(&file.hunks);
    let algorithm = diffler_core::diffalgo::DiffAlgorithm::default();
    let wider = diffler_core::git::rehunk_file(file, 10, algorithm, true).expect("rehunk");
    let whole =
        diffler_core::git::rehunk_file(file, u32::MAX, algorithm, true).expect("rehunk all");

    assert!(
        context_of(&wider) > default,
        "more context lines when widened"
    );
    assert_eq!(
        context_of(&whole),
        39,
        "whole file: every unchanged line shown"
    );
}

#[test]
fn clean_tree_is_empty() {
    let fx = Fixture::new();
    fx.write("a.txt", "hello\n");
    fx.commit_all("base");
    let model = vcs(&fx).working_tree_diff().expect("diff");
    assert!(model.files.is_empty());
}

#[test]
fn modified_file_produces_hunk_with_line_numbers() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\ntwo\nthree\n");
    fx.commit_all("base");
    fx.write("a.txt", "one\nTWO\nthree\n");
    let model = vcs(&fx).working_tree_diff().expect("diff");
    assert_eq!(model.files.len(), 1);
    let file = &model.files[0];
    assert_eq!(file.path, "a.txt");
    assert_eq!(file.status, FileStatus::Modified);
    assert_eq!(file.old_text.as_deref(), Some("one\ntwo\nthree\n"));
    assert_eq!(file.new_text.as_deref(), Some("one\nTWO\nthree\n"));
    assert_eq!(file.hunks.len(), 1);
    let lines = &file.hunks[0].lines;
    let deleted: Vec<_> = lines
        .iter()
        .filter(|l| l.kind == LineKind::Deleted)
        .collect();
    let added: Vec<_> = lines.iter().filter(|l| l.kind == LineKind::Added).collect();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].text, "two");
    assert_eq!(deleted[0].old_no, Some(2));
    assert_eq!(deleted[0].new_no, None);
    assert_eq!(added[0].text, "TWO");
    assert_eq!(added[0].new_no, Some(2));
}

#[test]
fn hunk_context_captures_the_enclosing_section() {
    let fx = Fixture::new();
    // the function sits beyond the three context lines, so git names it in
    // the hunk header
    let mut base = String::from("fn outer() {\n");
    for i in 1..=10 {
        writeln!(base, "    let v{i} = {i};").expect("write");
    }
    base.push_str("}\n");
    fx.write("a.rs", &base);
    fx.commit_all("base");
    fx.write("a.rs", &base.replace("let v6 = 6;", "let v6 = 60;"));

    let model = vcs(&fx).working_tree_diff().expect("diff");
    let hunk = &model.files[0].hunks[0];
    assert!(
        hunk.context.contains("fn outer()"),
        "enclosing function captured as context: {:?}",
        hunk.context
    );
    let lines = hunk.lines.clone();
    let id = diffler_core::model::hunk_id("a.rs", &lines, 0);
    assert_eq!(id, hunk.id, "context does not perturb the hunk id");
}

#[test]
fn two_hunks_with_identical_content_get_distinct_ids() {
    let fx = Fixture::new();
    let mut base = String::new();
    for i in 1..=20 {
        if i == 3 || i == 17 {
            base.push_str("dup\n");
        } else {
            writeln!(base, "line {i}").expect("write");
        }
    }
    fx.write("a.txt", &base);
    fx.commit_all("base");
    fx.write("a.txt", &base.replace("dup\n", "changed\n"));

    let model = GitVcs::open_with_settings(fx.root(), &DiffSettings::with_context(0))
        .expect("open")
        .working_tree_diff()
        .expect("diff");
    let hunks = &model.files[0].hunks;
    assert_eq!(hunks.len(), 2, "two separate, far-apart edits");
    assert_eq!(hunks[0].lines.len(), hunks[1].lines.len());
    for (a, b) in hunks[0].lines.iter().zip(&hunks[1].lines) {
        assert_eq!(a.kind, b.kind);
        assert_eq!(a.text, b.text);
    }
    assert_ne!(
        hunks[0].id, hunks[1].id,
        "identical content still gets distinct ids, so a cursor on the \
         second hunk never reseats onto the first"
    );
}

#[test]
fn top_of_file_hunk_has_empty_context() {
    let fx = Fixture::new();
    let mut base = String::new();
    for i in 1..=10 {
        writeln!(base, "line {i}").expect("write");
    }
    fx.write("a.txt", &base);
    fx.commit_all("base");
    fx.write("a.txt", &base.replace("line 1\n", "LINE ONE\n"));

    let model = vcs(&fx).working_tree_diff().expect("diff");
    assert_eq!(
        model.files[0].hunks[0].context, "",
        "no enclosing section above a top-of-file change"
    );
}

#[test]
fn modified_line_pair_carries_intraline_emphasis() {
    let fx = Fixture::new();
    fx.write("a.py", "value = old_name\nrest = 1\n");
    fx.commit_all("base");
    fx.write("a.py", "value = new_name\nrest = 1\n");
    let mut model = vcs(&fx).working_tree_diff().expect("diff");
    diffler_core::pairing::enrich_file(&mut model.files[0]);
    let lines = &model.files[0].hunks[0].lines;
    let deleted = lines
        .iter()
        .find(|l| l.kind == LineKind::Deleted)
        .expect("deleted line");
    let added = lines
        .iter()
        .find(|l| l.kind == LineKind::Added)
        .expect("added line");
    assert_eq!(deleted.text, "value = old_name");
    assert_eq!(added.text, "value = new_name");
    assert!(!deleted.emphasis.is_empty());
    assert!(!added.emphasis.is_empty());
    let old_hl: String = deleted
        .emphasis
        .iter()
        .map(|r| &deleted.text[r.clone()])
        .collect();
    let new_hl: String = added
        .emphasis
        .iter()
        .map(|r| &added.text[r.clone()])
        .collect();
    assert_eq!(old_hl, "old_name");
    assert_eq!(new_hl, "new_name");
}

#[test]
fn untracked_file_is_included_as_added_lines() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.write("new.txt", "alpha\nbeta\n");
    let model = vcs(&fx).working_tree_diff().expect("diff");
    let file = model
        .files
        .iter()
        .find(|f| f.path == "new.txt")
        .expect("untracked file present");
    assert_eq!(file.status, FileStatus::Untracked);
    let added: Vec<_> = file.hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Added)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(added, vec!["alpha", "beta"]);
}

#[test]
fn deleted_file_reported() {
    let fx = Fixture::new();
    fx.write("gone.txt", "bye\n");
    fx.commit_all("base");
    fx.remove("gone.txt");
    let model = vcs(&fx).working_tree_diff().expect("diff");
    let file = &model.files[0];
    assert_eq!(file.status, FileStatus::Deleted);
    assert!(file.new_text.is_none());
}

#[test]
fn staged_changes_are_included() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    fx.write("a.txt", "ONE\n");
    fx.stage("a.txt");
    let model = vcs(&fx).working_tree_diff().expect("diff");
    assert_eq!(model.files.len(), 1);
    assert_eq!(model.files[0].status, FileStatus::Modified);
}

#[test]
fn binary_file_flagged_without_hunks() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    std::fs::write(fx.root().join("blob.bin"), [0u8, 159, 146, 150]).expect("write");
    let model = vcs(&fx).working_tree_diff().expect("diff");
    let file = model
        .files
        .iter()
        .find(|f| f.path == "blob.bin")
        .expect("binary present");
    assert!(file.binary);
    assert!(file.hunks.is_empty());
}

#[test]
fn empty_repo_with_no_head_diffs_against_nothing() {
    let fx = Fixture::new();
    fx.write("first.txt", "hello\n");
    let model = vcs(&fx).working_tree_diff().expect("diff");
    let file = &model.files[0];
    assert_eq!(file.path, "first.txt");
    assert_eq!(file.status, FileStatus::Untracked);
}

#[test]
fn hunk_ids_survive_unrelated_edits() {
    let fx = Fixture::new();
    let mut base = String::new();
    for i in 1..=40 {
        writeln!(base, "line {i}").expect("write");
    }
    fx.write("a.txt", &base);
    fx.commit_all("base");
    let edit_one = base.replace("line 5\n", "LINE FIVE\n");
    fx.write("a.txt", &edit_one);
    let m1 = vcs(&fx).working_tree_diff().expect("diff");
    let id_before = m1.files[0].hunks[0].id.clone();
    let edit_two = edit_one.replace("line 35\n", "LINE THIRTY-FIVE\n");
    fx.write("a.txt", &edit_two);
    let m2 = vcs(&fx).working_tree_diff().expect("diff");
    assert!(m2.files[0].hunks.iter().any(|h| h.id == id_before));
    assert_eq!(m2.files[0].hunks.len(), 2);
}

#[test]
fn commit_diff_shows_only_that_commits_change() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    let root_oid = head_oid(&fx);
    fx.write("a.txt", "two\n");
    fx.write("b.txt", "other\n");
    fx.commit_all("second");
    let second_oid = head_oid(&fx);

    let v = vcs(&fx);
    let second = v.commit_diff(&second_oid).expect("diff");
    assert_eq!(second.files.len(), 2);
    let a = second
        .files
        .iter()
        .find(|f| f.path == "a.txt")
        .expect("a.txt");
    assert_eq!(a.status, FileStatus::Modified);
    let deleted: Vec<_> = a.hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Deleted)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(deleted, vec!["one"]);

    let root = v.commit_diff(&root_oid).expect("diff");
    assert_eq!(root.files.len(), 1);
    assert_eq!(root.files[0].status, FileStatus::Added);
}

#[test]
fn range_diff_combines_two_commits() {
    let fx = Fixture::new();
    fx.write("base.txt", "base\n");
    fx.commit_all("base");
    fx.write("a.txt", "from a\n");
    fx.commit_all("add a");
    let oldest = head_oid(&fx);
    fx.write("b.txt", "from b\n");
    fx.commit_all("add b");
    let newest = head_oid(&fx);

    let v = vcs(&fx);
    let model = v.range_diff(&oldest, &newest).expect("range diff");
    let paths: Vec<&str> = model.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["a.txt", "b.txt"]);
    assert!(model.files.iter().all(|f| f.status == FileStatus::Added));
}

#[test]
fn range_diff_of_a_single_commit_equals_commit_diff() {
    let fx = Fixture::new();
    fx.write("base.txt", "base\n");
    fx.commit_all("base");
    fx.write("base.txt", "changed\n");
    fx.commit_all("change");
    let oid = head_oid(&fx);

    let v = vcs(&fx);
    let range = v.range_diff(&oid, &oid).expect("range diff");
    let single = v.commit_diff(&oid).expect("commit diff");
    assert_eq!(range.files, single.files);
}

#[test]
fn range_diff_over_a_root_commit_uses_the_empty_tree() {
    let fx = Fixture::new();
    fx.write("a.txt", "from a\n");
    fx.commit_all("add a");
    let root = head_oid(&fx);
    fx.write("b.txt", "from b\n");
    fx.commit_all("add b");
    let newest = head_oid(&fx);

    let v = vcs(&fx);
    let model = v.range_diff(&root, &newest).expect("range diff");
    let paths: Vec<&str> = model.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["a.txt", "b.txt"]);
    assert!(model.files.iter().all(|f| f.status == FileStatus::Added));
}

#[test]
fn log_is_newest_first_with_decorations() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("first");
    fx.branch("marker");
    fx.write("a.txt", "two\n");
    fx.commit_all("second");

    let v = vcs(&fx);
    let entries = v.log(10, false).expect("log");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].subject, "second");
    assert_eq!(entries[1].subject, "first");
    assert_eq!(entries[0].oid7.len(), 7);
    assert!(entries[0].oid.starts_with(&entries[0].oid7));
    assert_eq!(entries[0].author, "test");
    assert!(entries[0].time_unix > 0);

    let branch = v.head().expect("head").branch.expect("on a branch");
    assert!(entries[0].refs.contains(&branch));
    assert!(entries[1].refs.contains(&"marker".to_owned()));

    assert_eq!(v.log(1, false).expect("log").len(), 1);
}

#[test]
fn log_of_every_branch_reaches_a_branch_head_does_not() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    let trunk = vcs(&fx).head().expect("head").branch.expect("on a branch");
    fx.branch("side");
    fx.checkout("side");
    fx.write("a.txt", "side\n");
    fx.commit_all("on the side");
    fx.checkout(&trunk);

    let v = vcs(&fx);
    let subjects = |all| -> Vec<String> {
        v.log(10, all)
            .expect("log")
            .into_iter()
            .map(|e| e.subject)
            .collect()
    };
    assert_eq!(subjects(false), ["base"]);
    let every = v.log(10, true).expect("log");
    assert_eq!(every[0].subject, "on the side");
    assert_eq!(every[0].parents, [every[1].oid.clone()]);
    assert!(every[1].parents.is_empty());
}

#[test]
fn log_on_unborn_repo_is_empty() {
    let fx = Fixture::new();
    assert!(vcs(&fx).log(10, false).expect("log").is_empty());
}

#[test]
fn head_reports_branch_oid_and_subject() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    let info = vcs(&fx).head().expect("head");
    assert!(info.branch.is_some());
    assert_eq!(info.oid7.len(), 7);
    assert_eq!(info.subject, "base");
    assert!(info.upstream.is_none());
}

#[test]
fn head_on_unborn_repo_has_no_oid() {
    let fx = Fixture::new();
    let info = vcs(&fx).head().expect("head");
    assert!(info.oid7.is_empty());
    assert!(info.subject.is_empty());
}

#[test]
fn head_follows_fixture_checkout() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.branch("side");
    fx.checkout("side");
    let info = vcs(&fx).head().expect("head");
    assert_eq!(info.branch.as_deref(), Some("side"));
}

#[test]
fn status_separates_staged_and_unstaged_edits_of_same_file() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\ntwo\n");
    fx.commit_all("base");
    fx.write("a.txt", "ONE\ntwo\n");
    fx.stage("a.txt");
    fx.write("a.txt", "ONE\nTWO\n");

    let st = vcs(&fx).status().expect("status");
    assert!(st.untracked.files.is_empty());

    let staged = &st.staged.files;
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].path, "a.txt");
    let staged_added: Vec<_> = staged[0].hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Added)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(staged_added, vec!["ONE"]);

    let unstaged = &st.unstaged.files;
    assert_eq!(unstaged.len(), 1);
    assert_eq!(unstaged[0].path, "a.txt");
    let unstaged_added: Vec<_> = unstaged[0].hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Added)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(unstaged_added, vec!["TWO"]);
}

#[test]
fn status_puts_untracked_in_its_own_section() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.write("new.txt", "fresh\n");

    let st = vcs(&fx).status().expect("status");
    assert_eq!(st.untracked.files.len(), 1);
    assert_eq!(st.untracked.files[0].path, "new.txt");
    assert_eq!(st.untracked.files[0].status, FileStatus::Untracked);
    assert!(st.unstaged.files.is_empty());
    assert!(st.staged.files.is_empty());
}

#[test]
fn branches_lists_locals_with_head_marker() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.branch("other");

    let v = vcs(&fx);
    let head_branch = v.head().expect("head").branch.expect("on a branch");
    let branches = v.branches().expect("branches");
    assert_eq!(branches.len(), 2);
    let current = branches
        .iter()
        .find(|b| b.name == head_branch)
        .expect("current listed");
    assert!(current.is_head);
    let other = branches
        .iter()
        .find(|b| b.name == "other")
        .expect("other listed");
    assert!(!other.is_head);
}

#[test]
fn branch_reports_ahead_and_behind_relative_to_upstream() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    let v = vcs(&fx);
    let branch_name = v.head().expect("head").branch.expect("on a branch");

    fx.branch("remote-work");
    fx.checkout("remote-work");
    fx.write("upstream.txt", "only on remote\n");
    fx.commit_all("remote only");
    let remote_oid = head_oid(&fx);
    fx.checkout(&branch_name);
    fx.track(&branch_name, &remote_oid);

    fx.write("a.txt", "two\n");
    fx.commit_all("second");
    fx.write("a.txt", "three\n");
    fx.commit_all("third");

    let branches = v.branches().expect("branches");
    let current = branches
        .iter()
        .find(|b| b.name == branch_name)
        .expect("current listed");
    assert_eq!(
        current.divergence, None,
        "a listing leaves the walk to the caller"
    );
    assert_eq!(
        v.divergence(&branch_name).expect("divergence"),
        Some((2, 1))
    );
}

#[test]
fn listing_branches_asks_no_upstream() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    for index in 0..25 {
        fx.branch(&format!("topic-{index}"));
    }

    let v = vcs(&fx);
    let branches = v.branches().expect("branches");

    assert!(branches.len() >= 25);
    assert!(
        branches.iter().all(|branch| branch.divergence.is_none()),
        "every divergence is left to the caller"
    );
}

#[test]
fn branch_without_upstream_reports_zero_divergence_and_still_appears() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.branch("solo");

    let v = vcs(&fx);
    let branches = v.branches().expect("branches");
    assert!(
        branches.iter().any(|b| b.name == "solo"),
        "branch without an upstream is still listed"
    );
    assert_eq!(v.divergence("solo").expect("divergence"), None);
}

#[test]
fn branch_tip_unix_matches_the_tip_commit_and_orders_newest_first() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all_at("base", 1_700_000_000);
    let head_branch = vcs(&fx).head().expect("head").branch.expect("on a branch");

    fx.branch("older");
    fx.checkout("older");
    fx.write("a.txt", "older tip\n");
    fx.commit_all_at("older tip", 1_700_000_100);
    fx.checkout(&head_branch);
    fx.write("a.txt", "newer tip\n");
    fx.commit_all_at("newer tip", 1_700_000_200);

    let v = vcs(&fx);
    let mut branches = v.branches().expect("branches");
    let newer = branches
        .iter()
        .find(|b| b.name == head_branch)
        .expect("head branch listed");
    assert_eq!(newer.tip_unix, 1_700_000_200);
    let older = branches
        .iter()
        .find(|b| b.name == "older")
        .expect("older branch listed");
    assert_eq!(older.tip_unix, 1_700_000_100);

    branches.sort_by_key(|b| std::cmp::Reverse(b.tip_unix));
    assert_eq!(branches[0].name, head_branch, "newest tip sorts first");
    assert_eq!(branches[1].name, "older");
}

#[test]
fn stage_moves_untracked_to_staged() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.write("new.txt", "fresh\n");

    let v = vcs(&fx);
    v.stage(Path::new("new.txt")).expect("stage");

    let st = v.status().expect("status");
    assert!(st.untracked.files.is_empty());
    assert!(st.unstaged.files.is_empty());
    assert_eq!(st.staged.files.len(), 1);
    assert_eq!(st.staged.files[0].path, "new.txt");
    assert_eq!(st.staged.files[0].status, FileStatus::Added);
}

#[test]
fn stage_records_a_worktree_deletion() {
    let fx = Fixture::new();
    fx.write("gone.txt", "bye\n");
    fx.commit_all("base");
    fx.remove("gone.txt");

    let v = vcs(&fx);
    v.stage(Path::new("gone.txt")).expect("stage");

    let st = v.status().expect("status");
    assert!(st.unstaged.files.is_empty());
    assert_eq!(st.staged.files.len(), 1);
    assert_eq!(st.staged.files[0].status, FileStatus::Deleted);
}

#[test]
fn unstage_reverses_stage() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    fx.write("a.txt", "ONE\n");

    let v = vcs(&fx);
    v.stage(Path::new("a.txt")).expect("stage");
    assert_eq!(v.status().expect("status").staged.files.len(), 1);

    v.unstage(Path::new("a.txt")).expect("unstage");
    let st = v.status().expect("status");
    assert!(st.staged.files.is_empty());
    assert_eq!(st.unstaged.files.len(), 1);
    assert_eq!(st.unstaged.files[0].path, "a.txt");
}

#[test]
fn stage_one_hunk_of_two_then_unstage_hunk_reverses() {
    let fx = Fixture::new();
    let mut base = String::new();
    for i in 1..=40 {
        writeln!(base, "line {i}").expect("write");
    }
    fx.write("a.txt", &base);
    fx.commit_all("base");
    let edited = base
        .replace("line 5\n", "LINE FIVE\n")
        .replace("line 35\n", "LINE THIRTY-FIVE\n");
    fx.write("a.txt", &edited);

    let v = vcs(&fx);
    let st = v.status().expect("status");
    assert_eq!(st.unstaged.files[0].hunks.len(), 2);
    let first = st.unstaged.files[0].hunks[0].id.clone();

    v.stage_hunk(Path::new("a.txt"), &first)
        .expect("stage hunk");

    let st = v.status().expect("status");
    assert_eq!(st.staged.files.len(), 1);
    assert_eq!(st.staged.files[0].hunks.len(), 1);
    assert_eq!(st.staged.files[0].hunks[0].id, first);
    assert_eq!(st.unstaged.files.len(), 1);
    assert_eq!(st.unstaged.files[0].hunks.len(), 1);

    v.unstage_hunk(Path::new("a.txt"), &first)
        .expect("unstage hunk");

    let st = v.status().expect("status");
    assert!(st.staged.files.is_empty());
    assert_eq!(st.unstaged.files[0].hunks.len(), 2);
}

fn select(
    file: &diffler_core::model::FileDiff,
    pick: impl Fn(&str) -> bool,
) -> diffler_core::model::LineSelection {
    let mut selection = diffler_core::model::LineSelection::default();
    for line in file.hunks.iter().flat_map(|hunk| &hunk.lines) {
        if pick(&line.text) {
            selection.insert(line);
        }
    }
    selection
}

#[test]
fn staging_lines_takes_only_those_lines_and_unstaging_gives_them_back() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\ntwo\nthree\n");
    fx.commit_all("base");
    fx.write("a.txt", "one\nTWO\nextra\nthree\nlast\n");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    let picked = select(&st.unstaged.files[0], |text| {
        text == "extra" || text == "last"
    });
    v.stage_lines(Path::new("a.txt"), &picked).expect("stage");

    let st = v.status().expect("status");
    assert_eq!(
        st.staged.files[0].new_text.as_deref(),
        Some("one\ntwo\nextra\nthree\nlast\n"),
        "the index holds the two picked lines and still the old `two`"
    );
    let left: Vec<&str> = st.unstaged.files[0]
        .hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| line.kind != diffler_core::model::LineKind::Context)
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(left, ["two", "TWO"]);

    let back = select(&st.staged.files[0], |text| text == "last");
    v.unstage_lines(Path::new("a.txt"), &back).expect("unstage");
    let st = v.status().expect("status");
    assert_eq!(
        st.staged.files[0].new_text.as_deref(),
        Some("one\ntwo\nextra\nthree\n")
    );
}

#[test]
fn staging_some_lines_of_an_untracked_file_adds_it_and_unstaging_them_all_drops_it() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.write("new.txt", "alpha\nbeta\ngamma");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    let picked = select(&st.untracked.files[0], |text| text != "beta");
    v.stage_lines(Path::new("new.txt"), &picked).expect("stage");
    let st = v.status().expect("status");
    assert_eq!(st.staged.files[0].status, FileStatus::Added);
    assert_eq!(st.staged.files[0].new_text.as_deref(), Some("alpha\ngamma"));

    let all = select(&st.staged.files[0], |_| true);
    v.unstage_lines(Path::new("new.txt"), &all)
        .expect("unstage");
    let st = v.status().expect("status");
    assert!(st.staged.files.is_empty());
    assert_eq!(st.untracked.files[0].path, "new.txt");
}

#[test]
fn staging_lines_under_text_attributes_stores_lf_endings() {
    let fx = Fixture::new();
    fx.write(".gitattributes", "*.txt text\n");
    fx.write("a.txt", "one\ntwo\n");
    fx.commit_all("base");
    fx.write("a.txt", "one\r\nTWO\r\nlast\r\n");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    let picked = select(&st.unstaged.files[0], |text| text.starts_with("last"));
    v.stage_lines(Path::new("a.txt"), &picked).expect("stage");

    let mut index = fx.repo.index().expect("index");
    index.read(true).expect("reread index");
    let entry = index.get_path(Path::new("a.txt"), 0).expect("entry");
    let blob = fx.repo.find_blob(entry.id).expect("blob");
    assert_eq!(blob.content(), b"one\ntwo\nlast\n");
}

#[cfg(unix)]
#[test]
fn staging_lines_of_a_symlink_is_refused() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    std::os::unix::fs::symlink("a.txt", fx.root().join("link")).expect("symlink");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    let file = st
        .untracked
        .files
        .iter()
        .find(|file| file.path == "link")
        .expect("link listed");
    let all = select(file, |_| true);
    assert!(matches!(
        v.stage_lines(Path::new("link"), &all),
        Err(VcsError::Rejected(_))
    ));
}

#[test]
fn stage_hunk_on_untracked_file_stages_it() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.write("new.txt", "alpha\nbeta\n");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    let id = st.untracked.files[0].hunks[0].id.clone();
    v.stage_hunk(Path::new("new.txt"), &id).expect("stage hunk");

    let st = v.status().expect("status");
    assert!(st.untracked.files.is_empty());
    assert!(st.unstaged.files.is_empty());
    assert_eq!(st.staged.files.len(), 1);
    assert_eq!(st.staged.files[0].path, "new.txt");
    assert_eq!(st.staged.files[0].status, FileStatus::Added);
    assert_eq!(
        st.staged.files[0].new_text.as_deref(),
        Some("alpha\nbeta\n")
    );
}

#[test]
fn stage_second_hunk_only_applies_at_its_offset() {
    let fx = Fixture::new();
    let mut base = String::new();
    for i in 1..=40 {
        writeln!(base, "line {i}").expect("write");
    }
    fx.write("a.txt", &base);
    fx.commit_all("base");
    let edited = base
        .replace("line 5\n", "LINE FIVE\n")
        .replace("line 35\n", "LINE THIRTY-FIVE\n");
    fx.write("a.txt", &edited);

    let v = vcs(&fx);
    let st = v.status().expect("status");
    assert_eq!(st.unstaged.files[0].hunks.len(), 2);
    let second = st.unstaged.files[0].hunks[1].id.clone();

    v.stage_hunk(Path::new("a.txt"), &second)
        .expect("stage hunk");

    let st = v.status().expect("status");
    assert_eq!(st.staged.files.len(), 1);
    assert_eq!(st.staged.files[0].hunks.len(), 1);
    assert_eq!(st.staged.files[0].hunks[0].id, second);
    let staged_text = st.staged.files[0].new_text.as_deref().expect("text");
    assert!(staged_text.contains("LINE THIRTY-FIVE"));
    assert!(!staged_text.contains("LINE FIVE"));
    assert_eq!(st.unstaged.files[0].hunks.len(), 1);
}

#[test]
fn stage_hunk_on_file_without_trailing_newline() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\ntwo\n");
    fx.commit_all("base");
    fx.write("a.txt", "one\ntwo\nthree");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    let id = st.unstaged.files[0].hunks[0].id.clone();
    v.stage_hunk(Path::new("a.txt"), &id).expect("stage hunk");

    let st = v.status().expect("status");
    assert!(st.unstaged.files.is_empty());
    assert_eq!(st.staged.files.len(), 1);
    assert_eq!(
        st.staged.files[0].new_text.as_deref(),
        Some("one\ntwo\nthree")
    );
}

#[test]
fn stage_hunk_on_crlf_file() {
    let fx = Fixture::new();
    fx.write("a.txt", "alpha\r\nbeta\r\n");
    fx.commit_all("base");
    fx.write("a.txt", "alpha\r\nBETA\r\n");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    let id = st.unstaged.files[0].hunks[0].id.clone();
    v.stage_hunk(Path::new("a.txt"), &id).expect("stage hunk");

    let st = v.status().expect("status");
    assert!(st.unstaged.files.is_empty());
    assert_eq!(st.staged.files.len(), 1);
    assert_eq!(
        st.staged.files[0].new_text.as_deref(),
        Some("alpha\r\nBETA\r\n")
    );
}

#[test]
fn stage_hunk_of_whole_file_deletion_records_the_delete() {
    let fx = Fixture::new();
    fx.write("gone.txt", "bye\n");
    fx.commit_all("base");
    fx.remove("gone.txt");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    let id = st.unstaged.files[0].hunks[0].id.clone();
    v.stage_hunk(Path::new("gone.txt"), &id)
        .expect("stage hunk");

    let st = v.status().expect("status");
    assert!(st.unstaged.files.is_empty());
    assert_eq!(st.staged.files.len(), 1);
    assert_eq!(st.staged.files[0].status, FileStatus::Deleted);
    // the fixture handle caches the index; reload to see what apply wrote
    let mut index = fx.repo.index().expect("index");
    index.read(true).expect("reload");
    assert!(index.get_path(Path::new("gone.txt"), 0).is_none());
}

#[test]
fn unstage_hunk_of_staged_new_file_returns_it_to_untracked() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.write("new.txt", "fresh\n");

    let v = vcs(&fx);
    v.stage(Path::new("new.txt")).expect("stage");
    let st = v.status().expect("status");
    assert_eq!(st.staged.files[0].status, FileStatus::Added);
    let id = st.staged.files[0].hunks[0].id.clone();

    v.unstage_hunk(Path::new("new.txt"), &id)
        .expect("unstage hunk");

    let st = v.status().expect("status");
    assert!(st.staged.files.is_empty(), "no phantom staged entry");
    assert!(st.unstaged.files.is_empty());
    assert_eq!(st.untracked.files.len(), 1);
    assert_eq!(st.untracked.files[0].path, "new.txt");
    // the fixture handle caches the index; reload to see what apply wrote
    let mut index = fx.repo.index().expect("index");
    index.read(true).expect("reload");
    assert!(index.get_path(Path::new("new.txt"), 0).is_none());
}

#[test]
fn stage_hunk_with_stale_id_is_rejected() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    fx.write("a.txt", "ONE\n");

    let v = vcs(&fx);
    let stale = diffler_core::model::HunkId("0000000000000000000000000000000000000000".into());
    let err = v.stage_hunk(Path::new("a.txt"), &stale).expect_err("stale");
    assert!(matches!(err, VcsError::Rejected(_)));
}

#[test]
fn discard_restores_modified_file() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    fx.write("a.txt", "CHANGED\n");

    let v = vcs(&fx);
    v.discard(Path::new("a.txt")).expect("discard");

    let content = std::fs::read_to_string(fx.root().join("a.txt")).expect("read");
    assert_eq!(content, "one\n");
    assert!(v.working_tree_diff().expect("diff").files.is_empty());
}

#[test]
fn discard_leaves_file_clean_under_autocrlf() {
    // checkout smudges LF->CRLF, so the file on disk differs in size from the
    // stored blob
    let fx = Fixture::new();
    {
        let mut config = fx.repo.config().expect("config");
        config.set_str("core.autocrlf", "true").expect("autocrlf");
        config.set_str("core.eol", "crlf").expect("eol");
    }
    fx.write("a.txt", "one\ntwo\nthree\n");
    fx.commit_all("base");
    fx.write("a.txt", "one\nCHANGED\nthree\n");

    let v = vcs(&fx);
    v.discard(Path::new("a.txt")).expect("discard");

    assert!(
        v.working_tree_diff().expect("diff").files.is_empty(),
        "discard left a phantom modification under autocrlf"
    );
    let status = v.status().expect("status");
    assert_eq!(status.unstaged.files.len(), 0, "phantom unstaged file");
}

#[test]
fn discard_deletes_untracked_file() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.write("junk.txt", "scratch\n");

    let v = vcs(&fx);
    v.discard(Path::new("junk.txt")).expect("discard");
    assert!(!fx.root().join("junk.txt").exists());
}

#[test]
fn discard_of_staged_file_is_rejected() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    fx.write("a.txt", "STAGED\n");

    let v = vcs(&fx);
    v.stage(Path::new("a.txt")).expect("stage");
    let err = v.discard(Path::new("a.txt")).expect_err("rejected");
    assert!(matches!(err, VcsError::Rejected(_)));
    let content = std::fs::read_to_string(fx.root().join("a.txt")).expect("read");
    assert_eq!(content, "STAGED\n");
}

#[test]
fn commit_creates_commit_and_clears_staged() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    fx.write("a.txt", "two\n");

    let v = vcs(&fx);
    v.stage(Path::new("a.txt")).expect("stage");
    let oid = v.commit("change a").expect("commit");
    assert_eq!(oid.len(), 40);

    assert!(v.status().expect("status").staged.files.is_empty());
    let entries = v.log(10, false).expect("log");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].subject, "change a");
    assert_eq!(entries[0].oid, oid);
}

#[cfg(unix)]
#[allow(clippy::expect_used)]
fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}")).expect("write script");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

#[cfg(unix)]
#[test]
fn staging_a_hunk_keeps_a_script_executable() {
    let fx = Fixture::new();
    let script = fx.root().join("run.sh");
    write_script(&script, "echo one\n");
    fx.commit_all("base");
    write_script(&script, "echo two\n");

    let v = vcs(&fx);
    let id = v.status().expect("status").unstaged.files[0].hunks[0]
        .id
        .clone();
    v.stage_hunk(Path::new("run.sh"), &id).expect("stage hunk");

    let index = git2::Repository::open(fx.root())
        .expect("open")
        .index()
        .expect("index");
    let entry = index.get_path(Path::new("run.sh"), 0).expect("entry");
    assert_eq!(entry.mode, 0o100_755);
}

#[cfg(unix)]
#[test]
fn commit_and_amend_sign_when_the_repo_config_asks() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    // git takes a signature from any gpg.program that reads the commit and
    // reports SIG_CREATED; an early exit breaks git's write to it
    let gpg = fx.root().join("fake-gpg");
    write_script(
        &gpg,
        "cat > /dev/null\nprintf '\\n[GNUPG:] SIG_CREATED \\n' >&2\necho FAKE-SIGNATURE\n",
    );
    let mut config = fx.repo.config().expect("config");
    config.set_bool("commit.gpgsign", true).expect("config");
    config
        .set_str("gpg.program", gpg.to_str().expect("utf-8 path"))
        .expect("config");

    let v = vcs(&fx);
    fx.write("a.txt", "two\n");
    v.stage(Path::new("a.txt")).expect("stage");
    let committed = v.commit("signed change").expect("commit");
    let reworded = v.amend(Some("signed reword"), false).expect("amend");
    for oid in [committed, reworded] {
        let (signature, _) = fx
            .repo
            .extract_signature(&git2::Oid::from_str(&oid).expect("oid"), None)
            .expect("the commit carries a signature");
        assert!(
            signature
                .as_str()
                .is_ok_and(|s| s.contains("FAKE-SIGNATURE"))
        );
    }
}

#[cfg(unix)]
#[test]
fn a_failing_commit_hook_rejects_the_commit_with_its_output() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    let before = head_oid(&fx);
    write_script(
        &fx.root().join(".git/hooks/pre-commit"),
        "echo 'a.txt:1 trailing space'\necho 'lint failed in a.txt' >&2\nexit 1\n",
    );

    let v = vcs(&fx);
    fx.write("a.txt", "two\n");
    v.stage(Path::new("a.txt")).expect("stage");
    let err = v.commit("blocked").expect_err("hook rejects");
    assert_eq!(err.to_string(), "lint failed in a.txt");
    let VcsError::Command { output, .. } = err else {
        panic!("a hook failure keeps its output: {err:?}");
    };
    assert!(output.contains("a.txt:1 trailing space"), "{output}");
    assert_eq!(head_oid(&fx), before);
}

#[cfg(unix)]
#[test]
fn staging_after_a_hook_restaged_a_file_keeps_the_hooks_version() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.write("b.txt", "one\n");
    fx.commit_all("base");
    write_script(
        &fx.root().join(".git/hooks/pre-commit"),
        "echo formatted > a.txt\ngit add a.txt\n",
    );

    let v = vcs(&fx);
    fx.write("a.txt", "unformatted\n");
    v.stage(Path::new("a.txt")).expect("stage");
    v.commit("format a").expect("commit");
    fx.write("b.txt", "two\n");
    v.stage(Path::new("b.txt")).expect("stage");

    let staged = v.status().expect("status").staged.files;
    let paths: Vec<&str> = staged.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["b.txt"]);
}

#[test]
fn empty_commit_message_is_rejected() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");

    let v = vcs(&fx);
    let err = v.commit("  \n").expect_err("rejected");
    assert!(matches!(err, VcsError::Rejected(_)));
}

#[test]
fn amend_rewrites_head_and_folds_in_the_index() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("first");

    let v = vcs(&fx);
    // stage a follow-up change and amend with a new message
    fx.write("b.txt", "two\n");
    v.stage(Path::new("b.txt")).expect("stage");
    let oid = v.amend(Some("first amended"), true).expect("amend");

    let entries = v.log(10, false).expect("log");
    assert_eq!(entries.len(), 1, "amend replaces HEAD, no new parent");
    assert_eq!(entries[0].subject, "first amended");
    assert_eq!(entries[0].oid, oid);
    assert!(v.status().expect("status").staged.files.is_empty());
}

#[test]
fn extend_reuses_the_head_message() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("keep this message");

    let v = vcs(&fx);
    fx.write("b.txt", "extra\n");
    v.stage(Path::new("b.txt")).expect("stage");
    v.amend(None, true).expect("extend");

    let entries = v.log(10, false).expect("log");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].subject, "keep this message", "message reused");
    assert!(v.working_tree_diff().expect("diff").files.is_empty());
}

#[test]
fn reword_changes_only_the_message_keeping_the_tree() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("old subject");

    let v = vcs(&fx);
    fx.write("b.txt", "ignored by reword\n");
    v.stage(Path::new("b.txt")).expect("stage");
    v.amend(Some("new subject"), false).expect("reword");

    let entries = v.log(10, false).expect("log");
    assert_eq!(entries[0].subject, "new subject");
    assert!(
        v.status()
            .expect("status")
            .staged
            .files
            .iter()
            .any(|f| f.path == "b.txt"),
        "reword keeps HEAD's tree; the staged change stays staged"
    );
}

#[test]
fn head_message_returns_the_full_subject() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("the subject line\n\nthe body\n");
    let message = vcs(&fx).head_message().expect("head message");
    assert!(message.starts_with("the subject line"));
    assert!(message.contains("the body"));
}

#[test]
fn amend_with_empty_message_is_rejected() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    let err = vcs(&fx).amend(Some("  \n"), false).expect_err("rejected");
    assert!(matches!(err, VcsError::Rejected(_)));
}

#[test]
fn branch_create_checkout_and_delete() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");

    let v = vcs(&fx);
    let original = v.head().expect("head").branch.expect("on a branch");

    v.create_branch("feature", true).expect("create");
    assert_eq!(v.head().expect("head").branch.as_deref(), Some("feature"));

    let err = v.delete_branch("feature").expect_err("current branch");
    assert!(matches!(err, VcsError::Rejected(_)));

    let branches = v.branches().expect("branches");
    let feature = branches
        .iter()
        .find(|b| b.name == "feature")
        .expect("feature listed");
    assert!(feature.is_head);

    v.checkout(&original).expect("checkout");
    assert_eq!(v.head().expect("head").branch, Some(original));
    v.delete_branch("feature").expect("delete");
    assert!(
        !v.branches()
            .expect("branches")
            .iter()
            .any(|b| b.name == "feature")
    );
}

#[test]
fn create_branch_without_checkout_keeps_head() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");

    let v = vcs(&fx);
    let original = v.head().expect("head").branch;
    v.create_branch("idle", false).expect("create");
    assert_eq!(v.head().expect("head").branch, original);
    assert!(
        v.branches()
            .expect("branches")
            .iter()
            .any(|b| b.name == "idle")
    );
}

#[test]
fn jj_verbs_decline_in_a_git_repo() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    let v = vcs(&fx);
    assert!(matches!(
        v.change(&ChangeOp::Undo),
        Err(VcsError::Rejected(message)) if message == JJ_ONLY
    ));
    assert!(matches!(
        v.rebase_onto_remote("main", "origin"),
        Err(VcsError::Rejected(_))
    ));
    assert!(matches!(
        v.commit_paths("x", &["a.txt".to_owned()]),
        Err(VcsError::Rejected(_))
    ));
    assert_eq!(v.pull_target().expect("target"), None);
    let head = head_oid(&fx);
    assert_eq!(v.commit_message(&head).expect("message"), "base");
}

#[test]
fn a_sparse_checkout_leaves_out_files_outside_its_cone_even_without_their_blobs() {
    let fx = Fixture::new();
    fx.write("kept.txt", "here\n");
    fx.write("elsewhere.txt", "not checked out\n");
    fx.commit_all("base");
    let mut index = fx.repo.index().expect("index");
    let mut entry = index
        .get_path(Path::new("elsewhere.txt"), 0)
        .expect("entry");
    entry.flags_extended |= git2::IndexEntryExtendedFlag::SKIP_WORKTREE.bits();
    let blob = entry.id.to_string();
    index.add(&entry).expect("mark skip-worktree");
    index.write().expect("write index");
    std::fs::remove_file(fx.root().join("elsewhere.txt")).expect("leave the cone");
    // a partial clone never downloads the blob, so we take ours away too
    let (dir, file) = blob.split_at(2);
    std::fs::remove_file(fx.root().join(".git/objects").join(dir).join(file))
        .expect("drop the blob");

    // a new file gives rename detection a pair to compare the missing blob with
    fx.write("fresh.txt", "new\n");

    let v = vcs(&fx);
    let st = v.status().expect("status");
    assert!(st.unstaged.files.is_empty(), "{:?}", st.unstaged.files);
    let paths: Vec<String> = v
        .working_tree_diff()
        .expect("diff")
        .files
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(paths, ["fresh.txt"]);

    v.stage_everything().expect("stage everything");
    let mut index = fx.repo.index().expect("index");
    index.read(true).expect("reread the index from disk");
    assert!(
        index.get_path(Path::new("elsewhere.txt"), 0).is_some(),
        "staging everything keeps the file outside the cone"
    );
    assert!(index.get_path(Path::new("fresh.txt"), 0).is_some());
}

#[test]
fn worktrees_list_the_main_one_and_every_linked_one_from_either_side() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    fx.branch("feat");
    let elsewhere = tempfile::tempdir().expect("tempdir");
    let linked_path = elsewhere.path().join("feat-tree");
    let feat = fx
        .repo
        .find_branch("feat", git2::BranchType::Local)
        .expect("branch")
        .into_reference();
    let mut options = git2::WorktreeAddOptions::new();
    options.reference(Some(&feat));
    fx.repo
        .worktree("feat-tree", &linked_path, Some(&options))
        .expect("add worktree");

    // git's own default names the first branch, so we read it back
    let first_branch = fx
        .repo
        .head()
        .expect("head")
        .shorthand()
        .unwrap_or_default()
        .to_owned();
    let from_main = vcs(&fx).worktrees().expect("worktrees");
    let labels: Vec<(&str, bool, bool)> = from_main
        .iter()
        .map(|w| (w.label.as_str(), w.main, w.current))
        .collect();
    assert_eq!(
        labels,
        [(first_branch.as_str(), true, true), ("feat", false, false)]
    );
    assert_eq!(from_main[1].subject, "base");
    assert_eq!(from_main[1].branch.as_deref(), Some("feat"));
    assert_eq!(from_main[1].name, "feat-tree");

    let from_linked = GitVcs::open(&linked_path)
        .expect("open linked")
        .worktrees()
        .expect("worktrees");
    let current: Vec<bool> = from_linked.iter().map(|w| w.current).collect();
    assert_eq!(current, [false, true], "the linked handle reads itself");

    std::fs::remove_dir_all(&linked_path).expect("remove folder");
    let after = vcs(&fx).worktrees().expect("worktrees");
    assert!(after[1].missing, "{after:?}");
}

#[test]
fn worktree_argv_adds_and_removes_through_the_git_cli() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    let v = vcs(&fx);
    let add = |branch: &str, new_branch| WorktreeOp::Add {
        path: "/tmp/w".into(),
        branch: branch.to_owned(),
        new_branch,
    };
    assert_eq!(
        v.worktree_argv(&add("feat", true)).expect("add new"),
        ["git", "worktree", "add", "-b", "feat", "/tmp/w"]
    );
    assert_eq!(
        v.worktree_argv(&add("feat", false)).expect("add existing"),
        ["git", "worktree", "add", "/tmp/w", "feat"]
    );
    let mut worktree = v.worktrees().expect("worktrees").remove(0);
    assert!(
        matches!(
            v.worktree_argv(&WorktreeOp::Remove {
                worktree: worktree.clone(),
                force: false
            }),
            Err(VcsError::Rejected(_))
        ),
        "the main worktree stays"
    );
    worktree.main = false;
    worktree.path = "/tmp/w".into();
    assert_eq!(
        v.worktree_argv(&WorktreeOp::Remove {
            worktree,
            force: true
        })
        .expect("remove"),
        ["git", "worktree", "remove", "--force", "/tmp/w"]
    );
}

#[test]
fn removing_a_worktree_whose_git_file_is_gone_forgets_it() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    let elsewhere = tempfile::tempdir().expect("tempdir");
    let linked_path = elsewhere.path().join("stale");
    fx.repo
        .worktree("stale", &linked_path, None)
        .expect("add worktree");
    std::fs::remove_file(linked_path.join(".git")).expect("remove .git file");
    let v = vcs(&fx);
    let stale = v.worktrees().expect("worktrees").remove(1);
    assert!(stale.missing, "{stale:?}");

    let argv = v
        .worktree_argv(&WorktreeOp::Remove {
            worktree: stale,
            force: false,
        })
        .expect("remove");
    let status = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(fx.dir.path())
        .status()
        .expect("run git");
    assert!(status.success(), "{argv:?}");
    assert_eq!(v.worktrees().expect("worktrees").len(), 1);
    assert!(linked_path.exists(), "the leftover folder stays");
}

#[test]
fn network_argv_maps_each_op_to_the_git_cli() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    let v = vcs(&fx);
    assert_eq!(
        v.network_argv(NetworkOp::Fetch).expect("fetch"),
        ["git", "fetch"]
    );
    assert_eq!(
        v.network_argv(NetworkOp::FetchAll).expect("fetch --all"),
        ["git", "fetch", "--all"]
    );
    assert_eq!(
        v.network_argv(NetworkOp::Push).expect("push"),
        ["git", "push"]
    );
    assert_eq!(
        v.network_argv(NetworkOp::PushSetUpstream {
            remote: "origin".into()
        })
        .expect("push -u"),
        ["git", "push", "-u", "origin", "HEAD"]
    );
    assert_eq!(
        v.network_argv(NetworkOp::Pull).expect("pull"),
        ["git", "pull"]
    );
    assert_eq!(
        v.network_argv(NetworkOp::PullFrom {
            remote: "origin".into(),
            branch: "main".into()
        })
        .expect("pull from"),
        ["git", "pull", "origin", "main"]
    );
    assert_eq!(
        v.network_argv(NetworkOp::PullRebase)
            .expect("pull --rebase"),
        ["git", "pull", "--rebase"]
    );
    assert_eq!(
        v.network_argv(NetworkOp::PullMerge)
            .expect("pull --no-rebase"),
        ["git", "pull", "--no-rebase"]
    );
}

#[test]
fn workdir_is_the_repo_working_tree() {
    let fx = Fixture::new();
    fx.write("a.txt", "x\n");
    fx.commit_all("base");
    let dir = vcs(&fx).workdir().expect("workdir");
    assert_eq!(
        dir.canonicalize().expect("canonicalize"),
        fx.root().canonicalize().expect("canonicalize")
    );
}

#[test]
fn amend_on_unborn_head_returns_error_not_panic() {
    let fx = Fixture::new();
    let err = vcs(&fx)
        .amend(Some("anything"), false)
        .expect_err("amend on unborn HEAD must fail");
    assert!(
        !matches!(err, VcsError::NoWorkdir),
        "unborn HEAD is not a missing workdir: {err}"
    );
}

#[test]
fn stash_push_clears_the_worktree_and_pop_restores_it() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\ntwo\nthree\n");
    fx.commit_all("init");
    fx.write("a.txt", "one\nTWO\nthree\n");
    let v = vcs(&fx);

    v.stash_push(None).expect("stash");
    assert!(
        v.working_tree_diff().expect("diff").files.is_empty(),
        "worktree matches HEAD after stashing"
    );

    v.stash_pop().expect("pop");
    let model = v.working_tree_diff().expect("diff");
    assert_eq!(model.files.len(), 1, "the change comes back");
    assert_eq!(model.files[0].path, "a.txt");
}

#[test]
fn stash_push_on_a_clean_tree_is_rejected() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("init");
    let err = vcs(&fx)
        .stash_push(None)
        .expect_err("nothing to stash on a clean tree");
    assert!(matches!(err, VcsError::Rejected(_)), "got {err:?}");
}

#[test]
fn stash_push_ignores_untracked_files() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("init");
    fx.write("untracked.txt", "new\n");
    let err = vcs(&fx)
        .stash_push(None)
        .expect_err("untracked-only is nothing to stash");
    assert!(matches!(err, VcsError::Rejected(_)), "got {err:?}");
}

#[test]
fn unpushed_is_none_without_a_remote_tracking_ref() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("init");
    assert!(vcs(&fx).unpushed(10).expect("unpushed").is_none());
}

#[test]
fn unpushed_stops_at_the_limit() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("init");
    fx.branch("elsewhere");
    fx.track("elsewhere", "HEAD");
    for n in 0..3 {
        fx.write("a.txt", &format!("line {n}\n"));
        fx.commit_all(&format!("commit {n}"));
    }
    let all = vcs(&fx)
        .unpushed(10)
        .expect("unpushed")
        .expect("has remote");
    assert_eq!(all.len(), 3, "everything past the remote ref: {all:?}");
    let capped = vcs(&fx).unpushed(2).expect("unpushed").expect("has remote");
    assert_eq!(capped.len(), 2);
    assert_eq!(capped[0].subject, "commit 2", "newest first");
}

#[test]
fn stash_pop_with_no_stash_is_rejected() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("init");
    let err = vcs(&fx).stash_pop().expect_err("no stash to pop");
    assert!(matches!(err, VcsError::Rejected(_)), "got {err:?}");
}

#[test]
fn stash_pop_that_conflicts_is_rejected() {
    let fx = Fixture::new();
    fx.write("a.txt", "base\n");
    fx.commit_all("init");
    fx.write("a.txt", "stashed change\n");
    let v = vcs(&fx);
    v.stash_push(None).expect("stash");
    fx.write("a.txt", "conflicting change\n");
    let err = v.stash_pop().expect_err("conflicting pop");
    assert!(matches!(err, VcsError::Rejected(_)), "got {err:?}");
}

#[test]
fn blame_attributes_each_line_to_the_commit_that_wrote_it() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\ntwo\n");
    fx.commit_all_at("first", 1_000);
    fx.write("a.txt", "one\ntwo\nthree\n");
    fx.commit_all_at("second", 2_000);

    let spans = vcs(&fx).blame(Path::new("a.txt")).expect("blame");
    let by_line: Vec<(u32, &str, i64)> = spans
        .iter()
        .map(|s| (s.start_line, s.summary.as_str(), s.time_unix))
        .collect();
    assert_eq!(
        by_line,
        vec![(1, "first", 1_000), (3, "second", 2_000)],
        "the untouched first two lines stay with the first commit"
    );
    assert!(spans.iter().all(|s| s.committed && s.oid7.len() == 7));
}

#[test]
fn blame_maps_onto_the_worktree_so_uncommitted_lines_are_their_own_span() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\ntwo\n");
    fx.commit_all("base");
    fx.write("a.txt", "inserted\none\ntwo\n");

    let spans = vcs(&fx).blame(Path::new("a.txt")).expect("blame");
    let first = spans.first().expect("a span");
    assert_eq!((first.start_line, first.line_count), (1, 1));
    assert!(!first.committed, "the new top line belongs to no commit");
    assert_eq!(
        spans.get(1).map(|s| (s.start_line, s.committed)),
        Some((2, true)),
        "the committed lines shift down instead of staying at line 1"
    );
}

#[test]
fn blame_at_a_past_commit_attributes_that_versions_lines() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("first");
    let first = head_oid(&fx);
    fx.write("a.txt", "one\ntwo\n");
    fx.commit_all("second");

    let spans = vcs(&fx)
        .blame_at(&first, Path::new("a.txt"))
        .expect("blame");
    let by_line: Vec<(u32, u32, &str)> = spans
        .iter()
        .map(|s| (s.start_line, s.line_count, s.summary.as_str()))
        .collect();
    assert_eq!(by_line, vec![(1, 1, "first")]);
}

fn history(fx: &Fixture, path: &str, limit: usize) -> Vec<(String, String)> {
    vcs(fx)
        .file_history(path, limit)
        .unwrap_or_default()
        .into_iter()
        .map(|version| (version.entry.subject, version.path))
        .collect()
}

fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(subject, path)| ((*subject).to_owned(), (*path).to_owned()))
        .collect()
}

#[test]
fn file_history_lists_the_commits_that_changed_the_file_newest_first() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("add a");
    fx.write("other.txt", "x\n");
    fx.commit_all("unrelated");
    fx.write("a.txt", "one\ntwo\n");
    fx.commit_all("edit a");

    assert_eq!(
        history(&fx, "a.txt", 500),
        owned(&[("edit a", "a.txt"), ("add a", "a.txt")])
    );
}

#[test]
fn file_history_stops_at_the_commit_that_added_the_file() {
    let fx = Fixture::new();
    fx.write("base.txt", "base\n");
    fx.commit_all("base");
    fx.write("a.txt", "one\n");
    fx.commit_all("add a");
    fx.write("a.txt", "one\ntwo\n");
    fx.commit_all("edit a");

    assert_eq!(
        history(&fx, "a.txt", 500),
        owned(&[("edit a", "a.txt"), ("add a", "a.txt")])
    );
}

#[test]
fn file_history_follows_a_rename_to_the_old_path() {
    let fx = Fixture::new();
    let body = "fn main() {\n    let a = 1;\n    let b = 2;\n    println!(\"{a} {b}\");\n}\n";
    fx.write("old.rs", body);
    fx.commit_all("add old");
    fx.write("old.rs", &format!("{body}// tail\n"));
    fx.commit_all("edit old");
    fx.remove("old.rs");
    {
        let mut index = fx.repo.index().expect("index");
        index.remove_path(Path::new("old.rs")).expect("unstage");
        index.write().expect("index write");
    }
    fx.write("new.rs", &format!("{body}// tail\n"));
    fx.commit_all("rename to new");
    fx.write("new.rs", &format!("{body}// tail\n// more\n"));
    fx.commit_all("edit new");

    assert_eq!(
        history(&fx, "new.rs", 500),
        owned(&[
            ("edit new", "new.rs"),
            ("rename to new", "new.rs"),
            ("edit old", "old.rs"),
            ("add old", "old.rs"),
        ])
    );
}

#[test]
fn file_history_stops_at_its_limit() {
    let fx = Fixture::new();
    for n in 0..5 {
        fx.write("a.txt", &format!("{n}\n"));
        fx.commit_all(&format!("edit {n}"));
    }
    assert_eq!(
        history(&fx, "a.txt", 3),
        owned(&[
            ("edit 4", "a.txt"),
            ("edit 3", "a.txt"),
            ("edit 2", "a.txt")
        ])
    );
}

#[test]
fn file_history_of_a_path_head_lacks_is_empty() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("add a");
    assert!(history(&fx, "missing.txt", 500).is_empty());
}

#[test]
fn gitattributes_declare_a_files_bucket() {
    let fx = Fixture::new();
    fx.write(
        ".gitattributes",
        "src/schema.rs linguist-generated=true\nnotes/** linguist-documentation\nlib/** linguist-vendored=true\n",
    );
    fx.write("src/schema.rs", "x\n");
    fx.write("src/lib.rs", "y\n");
    fx.write("lib/dep.rs", "z\n");
    fx.write("notes/plan.rs", "w\n");
    fx.commit_all("base");

    let vcs = vcs(&fx);
    let declared = |path: &str| {
        let rel = Path::new(path).to_path_buf();
        diffler_core::classify::declared(|name| vcs.attr(&rel, name))
    };
    assert_eq!(declared("src/schema.rs"), Some(Kind::Generated));
    assert_eq!(declared("lib/dep.rs"), Some(Kind::Generated));
    assert_eq!(declared("notes/plan.rs"), Some(Kind::Docs));
    assert_eq!(
        declared("src/lib.rs"),
        None,
        "a file the repo says nothing about is left to the table"
    );
}

#[test]
fn tracked_files_lists_the_index_not_the_worktree() {
    let fx = Fixture::new();
    fx.write("src/a.txt", "x\n");
    fx.write("b.txt", "y\n");
    fx.commit_all("base");
    fx.write("untracked.txt", "z\n");
    fx.write("staged.txt", "w\n");
    fx.stage("staged.txt");

    let files = vcs(&fx).tracked_files().expect("tracked");
    let names: Vec<String> = files
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(names, vec!["b.txt", "src/a.txt", "staged.txt"]);
}

#[test]
fn read_at_returns_the_files_content_in_that_commits_tree() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    let oid = head_oid(&fx);
    fx.write("a.txt", "changed\n");

    let content = vcs(&fx).read_at(&oid, "a.txt").expect("read_at");
    assert_eq!(
        content.as_deref(),
        Some("one\n"),
        "the commit's own tree, not the edited worktree"
    );
}

#[test]
fn read_at_is_none_for_a_path_the_commit_never_had() {
    let fx = Fixture::new();
    fx.write("a.txt", "one\n");
    fx.commit_all("base");
    let oid = head_oid(&fx);

    let content = vcs(&fx).read_at(&oid, "missing.txt").expect("read_at");
    assert_eq!(content, None);
}

mod diff_algorithm {
    use std::fmt::Write as _;
    use std::path::Path;

    use diffler_core::diffalgo::{DiffAlgorithm, DiffSettings};
    use diffler_core::git::GitVcs;
    use diffler_core::model::LineKind;
    use diffler_core::vcs::Vcs;

    use super::Fixture;

    // helper fns run outside #[test] fns, where clippy's test allowances don't reach
    #[allow(clippy::expect_used)]
    fn open(fx: &Fixture, algorithm: DiffAlgorithm) -> GitVcs {
        GitVcs::open_with_settings(
            fx.root(),
            &DiffSettings {
                algorithm,
                ..DiffSettings::default()
            },
        )
        .expect("open")
    }

    #[test]
    fn patience_and_myers_disagree_on_a_classic_case() {
        let fx = Fixture::new();
        fx.write(
            "a.txt",
            "begin\nrepeat\nrepeat\nunique_anchor\nrepeat\nrepeat\nend\n",
        );
        fx.commit_all("base");
        fx.write(
            "a.txt",
            "begin\nunique_anchor\nrepeat\nrepeat\nrepeat\nrepeat\nend\n",
        );

        let hunks = |algorithm| -> Vec<(LineKind, String)> {
            open(&fx, algorithm)
                .working_tree_diff()
                .expect("diff")
                .files[0]
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .map(|l| (l.kind, l.text.clone()))
                .collect()
        };
        let myers = hunks(DiffAlgorithm::Myers);
        let patience = hunks(DiffAlgorithm::Patience);
        assert_ne!(
            myers, patience,
            "patience aligns on unique lines differently than myers"
        );
    }

    #[test]
    fn histogram_finds_the_single_changed_line() {
        let fx = Fixture::new();
        let mut base = String::new();
        for i in 1..=10 {
            writeln!(base, "line {i}").expect("write");
        }
        fx.write("a.txt", &base);
        fx.commit_all("base");
        fx.write("a.txt", &base.replace("line 5\n", "LINE FIVE\n"));

        let model = open(&fx, DiffAlgorithm::Histogram)
            .working_tree_diff()
            .expect("diff");
        let lines = &model.files[0].hunks[0].lines;
        let deleted: Vec<&str> = lines
            .iter()
            .filter(|l| l.kind == LineKind::Deleted)
            .map(|l| l.text.as_str())
            .collect();
        let added: Vec<&str> = lines
            .iter()
            .filter(|l| l.kind == LineKind::Added)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(deleted, vec!["line 5"]);
        assert_eq!(added, vec!["LINE FIVE"]);
    }

    #[test]
    fn staging_stays_correct_under_every_algorithm() {
        for algorithm in DiffAlgorithm::ALL {
            let fx = Fixture::new();
            let mut base = String::new();
            for i in 1..=40 {
                writeln!(base, "line {i}").expect("write");
            }
            fx.write("a.txt", &base);
            fx.commit_all("base");
            let edited = base
                .replace("line 5\n", "LINE FIVE\n")
                .replace("line 35\n", "LINE THIRTY-FIVE\n");
            fx.write("a.txt", &edited);

            let v = open(&fx, algorithm);
            let st = v.status().expect("status");
            assert_eq!(
                st.unstaged.files[0].hunks.len(),
                2,
                "{algorithm}: two separate hunks"
            );
            let first = st.unstaged.files[0].hunks[0].id.clone();

            v.stage_hunk(Path::new("a.txt"), &first)
                .unwrap_or_else(|err| panic!("{algorithm}: stage hunk: {err}"));
            let st = v.status().expect("status");
            assert_eq!(st.staged.files.len(), 1, "{algorithm}: one file staged");
            assert_eq!(
                st.staged.files[0].hunks.len(),
                1,
                "{algorithm}: only the picked hunk staged"
            );
            let staged_text = st.staged.files[0].new_text.as_deref().expect("text");
            assert!(
                staged_text.contains("LINE FIVE"),
                "{algorithm}: the staged hunk landed"
            );
            assert!(
                !staged_text.contains("LINE THIRTY-FIVE"),
                "{algorithm}: the other hunk stayed unstaged"
            );

            v.unstage_hunk(Path::new("a.txt"), &first)
                .unwrap_or_else(|err| panic!("{algorithm}: unstage hunk: {err}"));
            let st = v.status().expect("status");
            assert!(
                st.staged.files.is_empty(),
                "{algorithm}: unstage reverses cleanly"
            );
            assert_eq!(st.unstaged.files[0].hunks.len(), 2, "{algorithm}");
        }
    }

    /// Stage hunk `pick` alone, check unstaging empties the index, and
    /// return the staged text.
    #[allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
    fn stage_alone(old: &str, new: &str, algorithm: DiffAlgorithm, pick: usize) -> String {
        let fx = Fixture::new();
        fx.write("a.txt", old);
        fx.commit_all("base");
        fx.write("a.txt", new);
        let v = open(&fx, algorithm);
        let picked = v.status().expect("status").unstaged.files[0].hunks[pick]
            .id
            .clone();
        v.stage_hunk(Path::new("a.txt"), &picked)
            .unwrap_or_else(|err| panic!("{algorithm}: stage hunk: {err}"));
        let st = v.status().expect("status");
        let staged = st.staged.files[0].new_text.clone().expect("text");
        let back = st.staged.files[0].hunks[0].id.clone();
        v.unstage_hunk(Path::new("a.txt"), &back)
            .unwrap_or_else(|err| panic!("{algorithm}: unstage hunk: {err}"));
        assert!(
            v.status().expect("status").staged.files.is_empty(),
            "{algorithm}: unstage restores the index"
        );
        staged
    }

    /// A periodic file matches the hunk at a shifted offset too, so a hunk
    /// placed by its own `+` start would land two lines early silently.
    #[test]
    fn a_later_hunk_staged_alone_lands_where_it_is_shown() {
        let pairs = "a\nb\n".repeat(15);
        let old = format!("t1\nt2\n{pairs}");
        let mut new = pairs;
        new.replace_range(20..21, "A");
        for algorithm in DiffAlgorithm::ALL {
            assert_eq!(
                stage_alone(&old, &new, algorithm, 1),
                format!("t1\nt2\n{new}"),
                "{algorithm}"
            );
        }
    }

    #[test]
    fn staging_keeps_line_endings_byte_for_byte_under_every_algorithm() {
        let cases = [
            ("a\r\nb\r\nc\r\n", "a\r\nB\r\nc\r\n"),
            ("a\r\nb\nc\r\n", "a\r\nB\nc\r\n"),
            ("a\nb\nc", "a\nb\nC"),
            ("a\nb\nc", "a\nb\nc\n"),
            ("a\nb\nc\n", "a\nb\nc"),
        ];
        for algorithm in DiffAlgorithm::ALL {
            for (old, new) in cases {
                assert_eq!(stage_alone(old, new, algorithm, 0), new, "{algorithm}");
            }
        }
    }

    #[test]
    fn histogram_keeps_gits_hunks_under_autocrlf() {
        let fx = Fixture::new();
        fx.repo
            .config()
            .expect("config")
            .set_str("core.autocrlf", "true")
            .expect("autocrlf");
        fx.write("a.txt", "a\r\nb\r\nc\r\nd\r\n");
        fx.commit_all("base");
        fx.write("a.txt", "a\r\nB\r\nc\r\nd\r\n");

        let v = open(&fx, DiffAlgorithm::Histogram);
        let hunks = &v.status().expect("status").unstaged.files[0].hunks;
        let changed: Vec<_> = hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind != LineKind::Context)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(changed, ["b", "B"]);
        v.stage_hunk(Path::new("a.txt"), &hunks[0].id)
            .expect("stage hunk");
        let st = v.status().expect("status");
        assert_eq!(st.staged.files[0].new_text.as_deref(), Some("a\nB\nc\nd\n"));
    }

    #[test]
    fn worktree_hunks_come_from_histogram_where_it_disagrees_with_myers() {
        let old = "begin\nrepeat\nrepeat\nunique_anchor\nrepeat\nrepeat\nend\n";
        let new = "begin\nunique_anchor\nrepeat\nrepeat\nrepeat\nrepeat\nend\n";
        let fx = Fixture::new();
        fx.write("a.txt", old);
        fx.commit_all("base");
        fx.write("a.txt", new);
        let unstaged = |algorithm| {
            open(&fx, algorithm)
                .status()
                .expect("status")
                .unstaged
                .files[0]
                .hunks
                .clone()
        };
        let histogram = unstaged(DiffAlgorithm::Histogram);
        assert_eq!(
            histogram,
            diffler_core::diffalgo::histogram_hunks(old, new, "a.txt", 3, true)
        );
        assert_ne!(histogram, unstaged(DiffAlgorithm::Myers));
    }
}
