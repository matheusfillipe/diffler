//! The PR review loop against the forge: pull the PR's line comments into
//! the local session (the same review UI everywhere) and push local comments
//! and replies back out.

use std::hash::{DefaultHasher, Hash, Hasher};

use diffler_core::session::{Anchor, Comment, CommentStatus, Reply};
use diffler_core::source::ReviewSource;

use super::App;

/// A PR whose moved head we are fetching, and the `get_pr` answer we hold
/// until its range sits on that head.
pub(crate) struct PrRefresh {
    pub(crate) pr: crate::ci::PullRequest,
    pub(crate) answer: Option<Box<crate::ci::PrConversation>>,
}
use crate::ci::{PrComment, ReviewVerdict};
use crate::text::plural;

/// One queued outbound post; results return as events and stamp `remote_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrPost {
    /// Every pending comment as one review: a single forge notification.
    Review {
        review: crate::ci::NewPrReview,
        /// Local ids the review covers; forge-owned copies replace them on
        /// the resync a successful submit triggers.
        comment_ids: Vec<String>,
    },
    Reply {
        number: u64,
        comment_id: String,
        reply_index: usize,
        parent_remote_id: String,
        body: String,
    },
    /// Resolve or unresolve a forge thread; the local status flips
    /// optimistically and reverts if the post fails.
    Resolve {
        number: u64,
        comment_id: String,
        thread_id: String,
        resolved: bool,
    },
    /// Rewrite one of our own forge comments (already edited locally).
    Edit {
        number: u64,
        comment_id: String,
        remote_id: String,
        body: String,
    },
    /// Delete one of our own forge comments; the local copy goes only after
    /// the forge confirms.
    Delete {
        number: u64,
        comment_id: String,
        remote_id: String,
    },
    /// A comment on the PR as a whole, from its page.
    Note {
        number: u64,
        body: String,
        reply_to: Option<Box<crate::ci::PrNote>>,
    },
    RequestReviewer {
        number: u64,
        login: String,
    },
}

/// What submitting a PR review would send to the forge.
#[derive(Debug, Default)]
pub(crate) struct PrPending {
    /// One entry per body: replies under an unsent comment flatten onto its
    /// anchor.
    pub review_comments: Vec<crate::ci::NewPrComment>,
    pub comment_ids: Vec<String>,
    /// Replies onto threads the forge already owns.
    pub replies: Vec<PrPost>,
    /// Agent-written bodies held back: a forge post carries the human's name.
    pub agent_withheld: usize,
    /// Whole-file comments held back because the forge has no slot for one.
    pub file_level: usize,
    /// The forge behind `file_level`, so the summary can name it.
    pub file_level_forge: Option<crate::ci::ProviderKind>,
}

impl PrPending {
    pub(crate) fn summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let (comments, replies) = (self.review_comments.len(), self.replies.len());
        lines.push(match (comments, replies) {
            (0, 0) => "no comments pending".to_owned(),
            (c, 0) => format!("posting {c} {}", plural(c, "comment", "comments")),
            (0, r) => format!("posting {r} thread {}", plural(r, "reply", "replies")),
            (c, r) => format!(
                "posting {}: {c} {}, {r} thread {}",
                comments + replies,
                plural(c, "comment", "comments"),
                plural(r, "reply", "replies")
            ),
        });
        if self.agent_withheld > 0 {
            lines.push(format!(
                "{} agent {} held back (the forge post is yours)",
                self.agent_withheld,
                plural(self.agent_withheld, "reply", "replies")
            ));
        }
        if self.file_level > 0 {
            let forge = self
                .file_level_forge
                .map_or_else(|| "this forge".to_owned(), |kind| kind.to_string());
            lines.push(format!(
                "{} whole-file {} held back ({forge} takes line comments only)",
                self.file_level,
                plural(self.file_level, "comment", "comments")
            ));
        }
        lines
    }
}

/// Queues the comment and its unposted replies as posts at one anchor,
/// withholding agent-authored bodies. We record the id only when nothing was
/// withheld, so a held-back reply keeps its local comment.
fn queue_bodies(
    pending: &mut PrPending,
    comment: &Comment,
    anchor: impl Fn(&str) -> crate::ci::NewPrComment,
) {
    let bodies = std::iter::once((comment.author.as_str(), comment.body.as_str())).chain(
        comment
            .replies
            .iter()
            .map(|reply| (reply.author.as_str(), reply.body.as_str())),
    );
    let (mut posted, mut withheld) = (false, false);
    for (author, body) in bodies {
        if author == crate::mcp::AGENT_AUTHOR {
            pending.agent_withheld += 1;
            withheld = true;
            continue;
        }
        posted = true;
        pending.review_comments.push(anchor(body));
    }
    if posted && !withheld {
        pending.comment_ids.push(comment.id.clone());
    }
}

/// Moves a published comment's unposted replies onto its forge copy and
/// returns the local ids to drop, so the original never duplicates the copy.
fn absorb_published_locals(roots: &mut [Comment], locals: &[Comment]) -> Vec<String> {
    let mut absorbed = Vec::new();
    for root in roots {
        let Some(local) = locals.iter().find(|c| {
            c.remote_id.is_none()
                && c.body == root.body
                && c.anchor.file == root.anchor.file
                && c.anchor.line == root.anchor.line
        }) else {
            continue;
        };
        root.replies.extend(
            local
                .replies
                .iter()
                .filter(|r| r.remote_id.is_none())
                .cloned(),
        );
        absorbed.push(local.id.clone());
    }
    absorbed
}

/// A forge comment's anchor, with the text its line reads in the PR's diff.
fn remote_anchor(item: &PrComment, model: &diffler_core::model::DiffModel) -> Anchor {
    let line_text = item.line.and_then(|line| {
        model
            .find_line(&item.path, line, !item.new_side)
            .map(|l| l.text.clone())
    });
    Anchor {
        file: item.path.clone(),
        line: item.start_line.or(item.line),
        line_end: item.start_line.and(item.line),
        on_old_side: !item.new_side,
        line_text,
        on_file: false,
    }
}

impl App {
    /// Open the forge's PR list; the entries arrive as an event.
    pub(crate) fn open_prs(&mut self) {
        if self.ci_remotes().is_empty() {
            self.info("no forge detected for this repo");
            return;
        }
        self.prs_cursor = 0;
        self.push_screen(super::Screen::Prs);
        self.pending_ci = Some(self.pr_list_request());
    }

    pub(crate) fn on_prs_event(&mut self, listed: Vec<crate::ci::ListedPr>) -> super::Flow {
        // the status screen renders `prs` too, so new rows can shift its cursor
        let anchor = self.status_cursor_anchor();
        self.prs.clear();
        for crate::ci::ListedPr { pr, summary } in listed {
            self.pr_summaries.insert(pr.number, summary);
            self.prs.push(pr);
        }
        self.status.prs_loaded = true;
        self.status.prs_in_flight = false;
        self.prs_cursor = self
            .prs_cursor
            .min(self.listed_prs().len().saturating_sub(1));
        self.restore_status_cursor(anchor);
        if let Some((id, slide)) = self.pending_walkthrough_open.take() {
            self.open_walkthrough(&id, slide);
        }
        self.retry_focus();
        super::Flow::Continue
    }

    pub(crate) fn dispatch_prs(&mut self, action: crate::keymap::Action) {
        use crate::keymap::Action;
        if let Some(cursor) = super::list_motion(self.prs_cursor, self.listed_prs().len(), action) {
            self.prs_cursor = cursor;
            return;
        }
        match action {
            Action::Refresh => self.pending_ci = Some(self.pr_list_request()),
            Action::Open => {
                if let Some(pr) = self.listed_prs().get(self.prs_cursor).cloned() {
                    self.open_pr_page(pr);
                }
            }
            Action::OpenPrDiff => {
                if let Some(pr) = self.listed_prs().get(self.prs_cursor).cloned() {
                    self.open_pr_review_for(pr);
                }
            }
            Action::BranchCheckout => self.checkout_selected_pr(),
            Action::PrWorktree => {
                if let Some(pr) = self.listed_prs().get(self.prs_cursor).cloned() {
                    self.pr_worktree(&pr);
                }
            }
            Action::Yank | Action::CopyUrl => {
                if let Some((url, label)) = self.selected_pr_url() {
                    self.copy_or_report(url, &label);
                }
            }
            Action::OpenUrl => {
                if let Some((url, label)) = self.selected_pr_url() {
                    self.open_or_report(url, &label);
                }
            }
            Action::RequestReviewer => {
                if let Some(number) = self.listed_prs().get(self.prs_cursor).map(|pr| pr.number) {
                    self.load_reviewer_candidates(number);
                }
            }
            _ => {}
        }
    }

    fn selected_pr_url(&mut self) -> Option<(Option<String>, String)> {
        let Some(pr) = self.listed_prs().get(self.prs_cursor) else {
            self.info("move to a pull request first");
            return None;
        };
        Some((pr.url.clone(), format!("#{}", pr.number)))
    }

    /// Several git ops can be in flight, so this label marks the ones whose
    /// result `git_finished` routes into the `pending_pr_*` slots.
    pub(crate) const PR_FETCH_PREFIX: &'static str = "fetch PR #";

    /// The remote a PR's head is fetched from and the ref its forge serves
    /// the head under.
    pub(crate) fn pr_head_source(&self, number: u64) -> (String, String) {
        self.ci_remotes.first().map_or_else(
            || {
                let head = crate::ci::ProviderKind::GitHub.pr_head_ref(number);
                ("origin".to_owned(), head)
            },
            |remote| {
                (
                    remote.name.clone(),
                    remote.detected.kind.pr_head_ref(number),
                )
            },
        )
    }

    pub(crate) fn pr_fetch_label(number: u64) -> String {
        format!("{}{number}", Self::PR_FETCH_PREFIX)
    }

    /// We fetch a pull request with `git`, which in a jj repo with no
    /// `.git` would fetch into whatever repo encloses it.
    pub(crate) fn declines_pr_fetch(&mut self) -> bool {
        if self.review.repo_root.join(".git").exists() {
            return false;
        }
        self.error("run `jj git colocation enable` to fetch pull requests into this repo");
        true
    }

    pub(crate) fn checkout_selected_pr(&mut self) {
        let Some(pr) = self.listed_prs().get(self.prs_cursor).cloned() else {
            return;
        };
        self.checkout_pr(&pr);
    }

    pub(crate) fn checkout_pr(&mut self, pr: &crate::ci::PullRequest) {
        let up_to_date = !self.head.oid7.is_empty() && pr.head_oid.starts_with(&self.head.oid7);
        if up_to_date && self.head.branch.as_deref() == Some(pr.head_ref.as_str()) {
            self.info(format!("already on {}", pr.head_ref));
            return;
        }
        // `gh pr checkout` runs git's own checkout, which jj would not see
        let github = self.review.vcs.native_git_checkout()
            && self
                .ci_remotes()
                .first()
                .is_some_and(|r| matches!(r.detected.kind, crate::ci::ProviderKind::GitHub));
        if github {
            self.pending_git = Some(super::GitOp {
                label: format!("checkout PR #{}", pr.number),
                argv: vec![
                    "gh".to_owned(),
                    "pr".to_owned(),
                    "checkout".to_owned(),
                    pr.number.to_string(),
                ],
            });
            return;
        }
        if self.queue_pr_fetch(pr) {
            self.pending_pr_switch = Some(pr.head_ref.clone());
        }
    }

    /// Fetch the PR's head into a local branch of its own name. `false` when
    /// this repo cannot fetch, which we have reported.
    pub(crate) fn queue_pr_fetch(&mut self, pr: &crate::ci::PullRequest) -> bool {
        self.queue_pr_git_fetch(pr.number, |head| {
            vec![format!("{head}:refs/heads/{}", pr.head_ref)]
        })
    }

    /// `git fetch` from the PR's remote, with refspecs built from its head ref.
    /// `false` when this repo cannot fetch, which we have reported.
    pub(crate) fn queue_pr_git_fetch(
        &mut self,
        number: u64,
        refspecs: impl FnOnce(&str) -> Vec<String>,
    ) -> bool {
        if self.declines_pr_fetch() {
            return false;
        }
        let (remote, head) = self.pr_head_source(number);
        let mut argv = vec!["git".to_owned(), "fetch".to_owned(), remote];
        argv.extend(refspecs(&head));
        self.pending_git = Some(super::GitOp {
            label: Self::pr_fetch_label(number),
            argv,
        });
        true
    }

    pub(crate) fn on_pr_comments_event(
        &mut self,
        number: u64,
        remote: &[PrComment],
        pr: Option<crate::ci::PullRequest>,
    ) -> super::Flow {
        if let Some(pr) = pr {
            self.on_pr_head_seen(&pr);
        }
        self.sync_pr_comments(number, remote);
        super::Flow::Continue
    }

    pub(crate) fn on_pr_posted_event(
        &mut self,
        post: &PrPost,
        result: Result<Option<PrComment>, String>,
    ) -> super::Flow {
        self.on_pr_posted(post, result);
        super::Flow::Continue
    }

    /// Replaces the forge-synced comments with the fresh listing; local ones
    /// (no `remote_id`) stay.
    pub(crate) fn sync_pr_comments(&mut self, number: u64, remote: &[PrComment]) {
        let source = ReviewSource::pr(number);
        let model = self.source_model(&source);
        let mut roots: Vec<Comment> = Vec::new();
        for item in remote.iter().filter(|c| c.reply_to.is_none()) {
            let status = if item.resolved {
                CommentStatus::Resolved
            } else {
                CommentStatus::Open
            };
            roots.push(Comment {
                id: format!("remote-{}", item.id),
                remote_id: Some(item.id.clone()),
                thread_id: item.thread_id.clone(),
                author: item.author.clone(),
                anchor: remote_anchor(item, &model),
                title: None,
                anchor_ref: None,
                body: item.body.clone(),
                status,
                replies: Vec::new(),
                at: item.at,
            });
        }
        let inflight = self.pr_posts_inflight.clone();
        let forge_resolves = self.forge_resolves_threads();
        for item in remote.iter().filter(|c| c.reply_to.is_some()) {
            if let Some(root) = roots.iter_mut().find(|c| c.remote_id == item.reply_to) {
                root.replies.push(Reply {
                    remote_id: Some(item.id.clone()),
                    author: item.author.clone(),
                    body: item.body.clone(),
                    at: item.at,
                });
            }
        }
        let session = self.review.session_for_mut(&source);
        // unsent replies and local status exist only here, so a re-import keeps them
        for root in &mut roots {
            let Some(prior) = session
                .comments
                .iter()
                .find(|c| c.remote_id == root.remote_id)
            else {
                continue;
            };
            // the forge owns resolution, except while our own flip is still in flight
            let flip_inflight = inflight
                .iter()
                .any(|key| key.starts_with(&resolve_key_prefix(&root.id)));
            root.status = if flip_inflight {
                prior.status
            } else {
                match (root.status, prior.status) {
                    (CommentStatus::Resolved, _) => CommentStatus::Resolved,
                    // a forge with no resolution API reports every thread
                    // open, so there the local flip is the only record
                    (_, CommentStatus::Resolved) if forge_resolves => CommentStatus::Open,
                    (_, prior) => prior,
                }
            };
            let edit_inflight = inflight
                .iter()
                .any(|key| key.starts_with(&edit_key_prefix(&root.id)));
            if edit_inflight {
                root.body.clone_from(&prior.body);
            }
            root.replies.extend(
                prior
                    .replies
                    .iter()
                    .filter(|r| r.remote_id.is_none())
                    .cloned(),
            );
        }
        let absorbed = absorb_published_locals(&mut roots, &session.comments);
        let mut merged: Vec<Comment> = session
            .comments
            .iter()
            .filter(|c| c.remote_id.is_none() && !absorbed.contains(&c.id))
            .cloned()
            .collect();
        merged.extend(roots);
        merged.sort_by_key(|c| c.at);
        // a write wakes the watcher, so an unchanged poll writing would loop forever
        if merged == session.comments {
            return;
        }
        session.comments = merged;
        if let Err(err) = self.review.save_for(&source) {
            self.error(err.to_string());
        }
        if let Some(diff) = self.diff.as_mut() {
            diff.invalidate();
        }
    }

    pub(crate) fn submit_pr_review(&mut self) {
        let ReviewSource::Pr { number } = self.active_review_source() else {
            self.info("not reviewing a PR: nothing to submit");
            return;
        };
        let Some(pending) = self.pr_pending(number) else {
            return;
        };
        self.modal = Some(super::Modal::ReviewVerdict {
            number,
            summary: pending.summary(),
        });
    }

    pub(crate) fn pr_review_verdict_chosen(&mut self, number: u64, verdict: ReviewVerdict) {
        self.open_input(
            "Review summary (optional)".to_owned(),
            String::new(),
            super::InputOp::ReviewBody { number, verdict },
        );
    }

    /// The anchored row's number on the other side. Some forges need both to
    /// place an unchanged line.
    fn counterpart_line(&self, anchor: &Anchor, line: u32) -> Option<u32> {
        let model = self
            .diff
            .as_ref()
            .and_then(|diff| diff.commit_model.as_ref())
            .unwrap_or_else(|| self.review.model());
        let row = model.find_line(&anchor.file, line, anchor.on_old_side)?;
        row.number_on(!anchor.on_old_side)
    }

    /// The confirmation dialog and the submit both read this plan.
    pub(crate) fn pr_pending(&self, number: u64) -> Option<PrPending> {
        let (_, head) = self.pr_ranges.get(&number).cloned()?;
        let session = self.review.session_for(&ReviewSource::pr(number));
        let mut pending = PrPending::default();
        let remote_kind = self.ci_remotes().first().map(|r| r.detected.kind);
        let file_comments_supported =
            remote_kind.is_none_or(|kind| crate::ci::capabilities_for(kind).file_comments);
        for comment in &session.comments {
            match (&comment.remote_id, comment.anchor.line) {
                (None, Some(line)) => {
                    let (start_line, line) = match comment.anchor.line_end {
                        Some(end) if end != line => (Some(line), end),
                        _ => (None, line),
                    };
                    queue_bodies(&mut pending, comment, |body| crate::ci::NewPrComment {
                        number,
                        head_oid: head.clone(),
                        path: comment.anchor.file.clone(),
                        line: Some(line),
                        start_line,
                        new_side: !comment.anchor.on_old_side,
                        counterpart: self.counterpart_line(&comment.anchor, line),
                        body: body.to_owned(),
                    });
                }
                (None, None) if file_comments_supported => {
                    queue_bodies(&mut pending, comment, |body| crate::ci::NewPrComment {
                        number,
                        head_oid: head.clone(),
                        path: comment.anchor.file.clone(),
                        line: None,
                        start_line: None,
                        new_side: !comment.anchor.on_old_side,
                        counterpart: None,
                        body: body.to_owned(),
                    });
                }
                (Some(parent), _) => {
                    for (reply_index, reply) in comment.replies.iter().enumerate() {
                        if reply.remote_id.is_none() {
                            if reply.author == crate::mcp::AGENT_AUTHOR {
                                pending.agent_withheld += 1;
                                continue;
                            }
                            pending.replies.push(PrPost::Reply {
                                number,
                                comment_id: comment.id.clone(),
                                reply_index,
                                parent_remote_id: parent.clone(),
                                body: reply.body.clone(),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        pending.file_level = if file_comments_supported {
            0
        } else {
            session
                .comments
                .iter()
                .filter(|c| c.remote_id.is_none() && c.anchor.line.is_none())
                .count()
        };
        pending.file_level_forge = (pending.file_level > 0).then_some(remote_kind).flatten();
        Some(pending)
    }

    /// We batch pending comments into one review so the forge sends a single
    /// notification; replies to existing threads post individually.
    pub(crate) fn queue_pr_review(&mut self, number: u64, verdict: ReviewVerdict, body: &str) {
        let Some((_, head)) = self.pr_ranges.get(&number).cloned() else {
            return;
        };
        let Some(PrPending {
            review_comments,
            comment_ids,
            replies,
            file_level,
            ..
        }) = self.pr_pending(number)
        else {
            return;
        };
        // GitHub requires a summary for request-changes; a bare COMMENT
        // review with nothing to say is an empty notification
        if verdict == ReviewVerdict::RequestChanges && body.is_empty() {
            self.info("request changes needs a summary");
            return;
        }
        if verdict == ReviewVerdict::Comment
            && review_comments.is_empty()
            && body.is_empty()
            && replies.is_empty()
        {
            self.info("nothing pending to submit");
            return;
        }
        let total = review_comments.len() + replies.len();
        let mut posts = replies;
        if !review_comments.is_empty() || verdict != ReviewVerdict::Comment || !body.is_empty() {
            posts.push(PrPost::Review {
                review: crate::ci::NewPrReview {
                    number,
                    head_oid: head,
                    verdict,
                    body: body.to_owned(),
                    comments: review_comments,
                },
                comment_ids,
            });
        }
        for post in posts {
            self.queue_pr_post(post);
        }
        let label = match verdict {
            ReviewVerdict::Approve => "approving",
            ReviewVerdict::RequestChanges => "requesting changes",
            ReviewVerdict::Comment => "commenting",
        };
        let mut message = format!(
            "submitting review: {label} ({total} {})…",
            plural(total, "comment", "comments")
        );
        if file_level > 0 {
            use std::fmt::Write as _;
            let _ = write!(
                message,
                " {file_level} whole-file {} held back",
                plural(file_level, "comment", "comments")
            );
        }
        self.info(message);
    }

    pub(crate) fn queue_pr_post(&mut self, post: PrPost) {
        if self.pr_posts_inflight.insert(post_key(&post)) {
            self.pending_pr_posts.push(post);
        }
    }

    /// We free the dedup keys too, or that comment could never post again.
    pub fn drop_pending_pr_posts(&mut self) {
        for post in self.pending_pr_posts.drain(..) {
            self.pr_posts_inflight.remove(&post_key(&post));
        }
    }

    /// A submitted review drops its local comments; the resync brings back
    /// the forge's copies.
    pub(crate) fn on_pr_posted(
        &mut self,
        post: &PrPost,
        result: Result<Option<PrComment>, String>,
    ) {
        self.pr_posts_inflight.remove(&post_key(post));
        let number = match post {
            PrPost::Note { number, body, .. } => {
                self.on_pr_note_posted(*number, body, result.map(|_| ()));
                return;
            }
            PrPost::RequestReviewer { number, login } => {
                self.on_reviewer_requested(*number, login, result.map(|_| ()));
                return;
            }
            PrPost::Review { review, .. } => review.number,
            PrPost::Reply { number, .. }
            | PrPost::Resolve { number, .. }
            | PrPost::Edit { number, .. }
            | PrPost::Delete { number, .. } => *number,
        };
        let source = ReviewSource::pr(number);
        match result {
            Ok(remote) => {
                let session = self.review.session_for_mut(&source);
                match post {
                    PrPost::Review { comment_ids, .. } => {
                        session.comments.retain(|c| !comment_ids.contains(&c.id));
                        self.pending_ci = Some(super::CiRequest::PrComments(number));
                    }
                    PrPost::Reply {
                        comment_id, body, ..
                    } => {
                        // a resync can reorder replies mid-flight, so we match by body
                        if let Some(r) = session
                            .comments
                            .iter_mut()
                            .find(|c| c.id == *comment_id)
                            .and_then(|c| {
                                c.replies
                                    .iter_mut()
                                    .find(|r| r.remote_id.is_none() && r.body == *body)
                            })
                        {
                            r.remote_id = remote.map(|c| c.id);
                        }
                    }
                    PrPost::Resolve { .. }
                    | PrPost::Edit { .. }
                    | PrPost::Note { .. }
                    | PrPost::RequestReviewer { .. } => {}
                    PrPost::Delete { comment_id, .. } => {
                        session.comments.retain(|c| c.id != *comment_id);
                        self.pending_ci = Some(super::CiRequest::PrComments(number));
                    }
                }
                if let Err(err) = self.review.save_for(&source) {
                    self.error(err.to_string());
                }
                if let Some(diff) = self.diff.as_mut() {
                    diff.invalidate();
                }
            }
            Err(err) => {
                if let PrPost::Resolve {
                    comment_id,
                    resolved,
                    ..
                } = post
                {
                    let session = self.review.session_for_mut(&source);
                    if let Some(comment) = session.comments.iter_mut().find(|c| c.id == *comment_id)
                    {
                        comment.status = if *resolved {
                            CommentStatus::Open
                        } else {
                            CommentStatus::Resolved
                        };
                    }
                    if let Some(diff) = self.diff.as_mut() {
                        diff.invalidate();
                    }
                }
                self.error(format!("posting to the PR failed: {err}"));
            }
        }
    }

    /// `true` while we fetch this PR's moved head.
    pub(crate) fn on_pr_head_seen(&mut self, pr: &crate::ci::PullRequest) -> bool {
        if self.refresh_for(pr.number).is_some() {
            return true;
        }
        let moved = self
            .pr_ranges
            .get(&pr.number)
            .is_some_and(|(_, head)| *head != pr.head_oid);
        let opening = self.pending_pr_open.as_ref().map(|open| open.number);
        if !moved || opening == Some(pr.number) {
            return false;
        }
        if let Some((base, head)) = self.resolve_pr_range(pr) {
            self.move_pr_range(pr.number, base, head);
            return false;
        }
        if !self.queue_pr_head_fetch(pr) {
            return false;
        }
        self.pending_pr_refresh.push(PrRefresh {
            pr: pr.clone(),
            answer: None,
        });
        true
    }

    /// The PR diff on screen reopens in place; anywhere else, a walkthrough
    /// about the PR included, we move the range and leave the human's screen.
    fn move_pr_range(&mut self, number: u64, base: String, head: String) {
        let source = ReviewSource::pr(number);
        if self.diff.as_ref().is_some_and(|diff| diff.source == source) {
            self.info(format!("PR #{number} head moved: refreshing the diff"));
            self.open_pr_diff(number, &base, &head);
        } else {
            self.set_pr_range(number, base, head);
        }
    }

    pub(crate) fn refresh_for(&mut self, number: u64) -> Option<&mut PrRefresh> {
        self.pending_pr_refresh
            .iter_mut()
            .find(|refresh| refresh.pr.number == number)
    }

    /// `false` when `label` is no refresh fetch of ours. An agent's `get_pr`
    /// waits for this, so it never reads the PR against its old head.
    pub(crate) fn finish_pr_refresh(&mut self, label: &str, ok: bool) -> bool {
        let Some(index) = self
            .pending_pr_refresh
            .iter()
            .position(|refresh| Self::pr_fetch_label(refresh.pr.number) == label)
        else {
            return false;
        };
        let refresh = self.pending_pr_refresh.swap_remove(index);
        if let Some((base, head)) = self.resolve_pr_range(&refresh.pr).filter(|_| ok) {
            self.move_pr_range(refresh.pr.number, base, head);
        }
        if let Some(answer) = refresh.answer {
            self.answer_pr_waiters(refresh.pr.number, &Ok(answer));
        }
        true
    }

    pub(crate) fn queue_pr_comment_edit(
        &mut self,
        source: &ReviewSource,
        comment_id: &str,
        body: &str,
    ) {
        let ReviewSource::Pr { number } = source else {
            return;
        };
        let remote = self
            .review
            .session_for(source)
            .comments
            .iter()
            .find(|c| c.id == comment_id)
            .and_then(|c| c.remote_id.clone());
        let Some(remote_id) = remote else {
            return;
        };
        let post = PrPost::Edit {
            number: *number,
            comment_id: comment_id.to_owned(),
            remote_id,
            body: body.to_owned(),
        };
        self.queue_pr_post(post);
    }

    /// The local copy stays until the forge confirms, so a rejection loses nothing.
    pub(crate) fn queue_pr_comment_delete(
        &mut self,
        number: u64,
        comment_id: &str,
        remote_id: &str,
    ) {
        let post = PrPost::Delete {
            number,
            comment_id: comment_id.to_owned(),
            remote_id: remote_id.to_owned(),
        };
        self.queue_pr_post(post);
    }

    /// `false` when the comment has no thread handle yet, and then the caller
    /// must not flip anything locally.
    pub(crate) fn queue_pr_resolve(
        &mut self,
        number: u64,
        comment_id: &str,
        resolved: bool,
    ) -> bool {
        // a forge with no resolution API keeps the flip in the session
        if !self.forge_resolves_threads() {
            return true;
        }
        let thread = self
            .review
            .session_for(&ReviewSource::pr(number))
            .comments
            .iter()
            .find(|c| c.id == comment_id)
            .and_then(|c| c.thread_id.clone());
        let Some(thread_id) = thread else {
            self.info("no forge thread for this comment yet: sync pending");
            return false;
        };
        let post = PrPost::Resolve {
            number,
            comment_id: comment_id.to_owned(),
            thread_id,
            resolved,
        };
        self.queue_pr_post(post);
        true
    }

    fn forge_resolves_threads(&self) -> bool {
        self.ci_remotes()
            .first()
            .is_none_or(|remote| crate::ci::capabilities_for(remote.detected.kind).resolve_threads)
    }
}

/// Resolve keys carry the direction so a quick toggle back still posts; edit
/// keys carry a body hash so a follow-up edit still posts.
fn post_key(post: &PrPost) -> String {
    match post {
        PrPost::Review { review, .. } => format!("review-{}", review.number),
        PrPost::Reply {
            comment_id,
            reply_index,
            ..
        } => format!("r-{comment_id}-{reply_index}"),
        PrPost::Resolve {
            comment_id,
            resolved,
            ..
        } => format!("res-{comment_id}-{resolved}"),
        PrPost::Edit {
            comment_id, body, ..
        } => format!("e-{comment_id}-{:x}", body_hash(body)),
        PrPost::Note { number, body, .. } => format!("n-{number}-{:x}", body_hash(body)),
        PrPost::Delete { comment_id, .. } => format!("d-{comment_id}"),
        PrPost::RequestReviewer { number, login } => format!("rr-{number}-{login}"),
    }
}

fn body_hash(body: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    body.hash(&mut hasher);
    hasher.finish()
}

fn resolve_key_prefix(comment_id: &str) -> String {
    format!("res-{comment_id}-")
}

fn edit_key_prefix(comment_id: &str) -> String {
    format!("e-{comment_id}-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LoadedConfig;
    use crate::test_support::standard_fixture;

    fn listed_pr(url: Option<&str>) -> crate::ci::PullRequest {
        crate::ci::PullRequest {
            number: 9,
            title: "remote only".into(),
            url: url.map(str::to_owned),
            base_ref: "main".into(),
            head_ref: "feat/remote".into(),
            head_oid: "0000000000000000000000000000000000000abc".into(),
            author: "reviewer".into(),
        }
    }

    #[test]
    fn y_copies_the_forge_url_of_the_selected_pull_request() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.prs = vec![listed_pr(Some(
            "https://example.invalid/acme/widgets/pull/9",
        ))];

        app.dispatch_prs(crate::keymap::Action::CopyUrl);
        assert_eq!(
            app.pending_clipboard.as_deref(),
            Some("https://example.invalid/acme/widgets/pull/9")
        );
    }

    #[test]
    fn copying_a_pull_request_with_no_url_says_so_and_copies_nothing() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.prs = vec![listed_pr(None)];

        app.dispatch_prs(crate::keymap::Action::CopyUrl);
        assert!(app.pending_clipboard.is_none());
        assert!(
            app.message
                .as_ref()
                .is_some_and(|m| m.text.contains("no URL for #9")),
            "{:?}",
            app.message
        );
    }

    #[test]
    fn copying_with_an_empty_pull_request_list_copies_nothing() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.dispatch_prs(crate::keymap::Action::CopyUrl);
        assert!(app.pending_clipboard.is_none());
    }

    fn this_branch_pr(app: &App, head_oid: String) -> crate::ci::PullRequest {
        crate::ci::PullRequest {
            number: 2,
            title: "this branch".into(),
            url: None,
            base_ref: "main".into(),
            head_ref: app.head.branch.clone().expect("on a branch"),
            head_oid,
            author: "alice".into(),
        }
    }

    #[test]
    fn checking_out_the_pr_already_checked_out_says_so() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("a head commit");
        app.prs = vec![this_branch_pr(&app, head)];
        app.checkout_selected_pr();
        assert!(app.pending_git.is_none(), "nothing to fetch");
        let branch = app.head.branch.clone().expect("on a branch");
        assert_eq!(
            app.message.as_ref().map(|m| m.text.clone()),
            Some(format!("already on {branch}"))
        );
    }

    /// A PR from a fork's branch of the same name, or one with newer commits,
    /// shares the branch name but not the commit, so it still checks out.
    #[test]
    fn a_pr_on_a_branch_of_the_same_name_but_another_commit_still_checks_out() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.prs = vec![this_branch_pr(
            &app,
            "0000000000000000000000000000000000000abc".to_owned(),
        )];
        app.checkout_selected_pr();
        assert!(app.pending_git.is_some(), "the PR head is fetched");
    }

    /// GitLab serves a merge request's head under its own ref, so reviewing
    /// one that isn't local fetches that ref from the GitLab remote.
    #[test]
    fn reviewing_a_gitlab_merge_request_fetches_its_own_head_ref() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.ci_remotes = vec![super::super::CiRemote {
            name: "gitlab".into(),
            detected: crate::ci::Detected {
                kind: crate::ci::ProviderKind::GitLab,
                host: Some("gitlab.example.com".into()),
            },
            url: None,
        }];
        app.prs = vec![crate::ci::PullRequest {
            number: 3,
            title: "remote only".into(),
            url: None,
            base_ref: "main".into(),
            head_ref: "feat/remote".into(),
            head_oid: "0000000000000000000000000000000000000abc".into(),
            author: "alice".into(),
        }];
        app.dispatch_prs(crate::keymap::Action::OpenPrDiff);
        let git = app.pending_git.take().expect("fetch queued");
        assert_eq!(git.argv.get(2).map(String::as_str), Some("gitlab"));
        assert!(
            git.argv.iter().any(|a| a == "refs/merge-requests/3/head"),
            "{:?}",
            git.argv
        );
    }

    #[test]
    fn reviewing_a_listed_pr_never_needs_a_checkout() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.prs = vec![crate::ci::PullRequest {
            number: 9,
            title: "remote only".into(),
            url: None,
            base_ref: "main".into(),
            head_ref: "feat/remote".into(),
            head_oid: "0000000000000000000000000000000000000abc".into(),
            author: "alice".into(),
        }];
        app.dispatch_prs(crate::keymap::Action::OpenPrDiff);
        // the head isn't local: the open fetches the pull ref, not a branch
        let git = app.pending_git.take().expect("fetch queued");
        assert!(
            git.argv.iter().any(|a| a == "refs/pull/9/head"),
            "{:?}",
            git.argv
        );
        assert_eq!(app.pending_pr_open.as_ref().map(|p| p.number), Some(9));
    }

    #[test]
    fn the_submit_summary_counts_what_gets_posted_including_agent_replies() {
        let fixture = standard_fixture();
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    43\n}\n");
        fixture.stage("src/lib.rs");
        fixture.commit_all("bump");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(3, &base, &head);
        app.sync_pr_comments(
            3,
            &[PrComment {
                id: "55".into(),
                path: "src/lib.rs".into(),
                line: Some(1),
                new_side: true,
                body: "remote".into(),
                author: "alice".into(),
                reply_to: None,
                start_line: None,
                thread_id: None,
                resolved: false,
                at: 1,
            }],
        );
        let source = ReviewSource::pr(3);
        let session = app.review.session_for_mut(&source);
        let remote_id = session.comments[0].id.clone();
        session.reply(&remote_id, crate::mcp::AGENT_AUTHOR, "agent on the thread");
        let local = session
            .add_comment(
                Anchor {
                    file: "src/lib.rs".into(),
                    line: Some(2),
                    line_end: None,
                    on_old_side: false,
                    line_text: None,
                    on_file: false,
                },
                "reviewer",
                "human comment",
            )
            .id
            .clone();
        session.reply(&local, crate::mcp::AGENT_AUTHOR, "agent under the comment");
        session.add_comment(
            Anchor {
                file: "src/lib.rs".into(),
                line: None,
                line_end: None,
                on_old_side: false,
                line_text: None,
                on_file: false,
            },
            "reviewer",
            "file level",
        );

        // with no ci remote we assume a forge that takes whole-file comments
        let pending = app.pr_pending(3).expect("plan");
        assert_eq!(
            pending
                .review_comments
                .iter()
                .map(|c| c.body.as_str())
                .collect::<Vec<_>>(),
            vec!["human comment", "file level"]
        );
        assert!(pending.replies.is_empty(), "the agent's thread reply stays");
        assert_eq!(pending.agent_withheld, 2);
        assert_eq!(pending.file_level, 0);
        assert_eq!(
            pending.summary(),
            vec![
                "posting 2 comments".to_owned(),
                "2 agent replies held back (the forge post is yours)".to_owned(),
            ]
        );

        app.queue_pr_review(3, ReviewVerdict::Comment, "");
        let posted: Vec<String> = app
            .pending_pr_posts
            .iter()
            .flat_map(|post| match post {
                PrPost::Review { review, .. } => {
                    review.comments.iter().map(|c| c.body.clone()).collect()
                }
                PrPost::Reply { body, .. } => vec![body.clone()],
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(
            posted,
            vec!["human comment".to_owned(), "file level".to_owned()],
            "nothing the agent wrote reaches the forge"
        );
    }

    fn file_level_comment(app: &mut App, number: u64) {
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        app.pr_ranges.insert(number, (head.clone(), head));
        app.review
            .session_for_mut(&ReviewSource::pr(number))
            .add_comment(
                Anchor {
                    file: "app.txt".into(),
                    line: None,
                    line_end: None,
                    on_old_side: false,
                    line_text: None,
                    on_file: false,
                },
                "reviewer",
                "about the whole file",
            );
    }

    /// Forgejo has no slot for a whole-file comment.
    #[test]
    fn a_forge_with_no_file_level_comments_holds_it_back_and_names_itself() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.ci_remotes = vec![super::super::CiRemote {
            name: "origin".into(),
            detected: crate::ci::Detected {
                kind: crate::ci::ProviderKind::Forgejo,
                host: Some("forge.example.com".into()),
            },
            url: None,
        }];
        file_level_comment(&mut app, 4);

        let pending = app.pr_pending(4).expect("plan");
        assert!(
            pending.review_comments.is_empty(),
            "Forgejo has no slot for it"
        );
        assert_eq!(pending.file_level, 1);
        assert_eq!(
            pending.summary(),
            vec![
                "no comments pending".to_owned(),
                "1 whole-file comment held back (Forgejo takes line comments only)".to_owned(),
            ]
        );
    }

    #[test]
    fn a_forge_with_file_level_comments_posts_it_alongside_the_line_ones() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.ci_remotes = vec![super::super::CiRemote {
            name: "origin".into(),
            detected: crate::ci::Detected {
                kind: crate::ci::ProviderKind::GitHub,
                host: None,
            },
            url: None,
        }];
        file_level_comment(&mut app, 4);

        let pending = app.pr_pending(4).expect("plan");
        assert_eq!(pending.review_comments.len(), 1);
        assert_eq!(pending.review_comments[0].line, None);
        assert_eq!(pending.file_level, 0);
        assert_eq!(pending.summary(), vec!["posting 1 comment".to_owned()]);
    }

    #[test]
    fn an_added_comment_is_withheld_unless_authored_as_the_human() {
        let fixture = standard_fixture();
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    43\n}\n");
        fixture.stage("src/lib.rs");
        fixture.commit_all("bump");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(3, &base, &head);

        let crate::mcp::McpResponse::Added { id: agent_id } =
            app.handle_mcp(crate::mcp::McpRequestKind::AddComment {
                file: "src/lib.rs".to_owned(),
                line: 2,
                line_end: None,
                body: "agent found this".to_owned(),
                as_human: false,
                outside_diff: false,
                review: None,
            })
        else {
            panic!("expected an added comment");
        };
        let pending = app.pr_pending(3).expect("plan");
        assert!(
            pending.review_comments.is_empty(),
            "an agent-authored comment is withheld"
        );
        assert_eq!(pending.agent_withheld, 1);
        assert!(!pending.comment_ids.contains(&agent_id));

        let crate::mcp::McpResponse::Added { id: human_id } =
            app.handle_mcp(crate::mcp::McpRequestKind::AddComment {
                file: "src/lib.rs".to_owned(),
                line: 2,
                line_end: None,
                body: "claimed by the human".to_owned(),
                as_human: true,
                outside_diff: false,
                review: None,
            })
        else {
            panic!("expected an added comment");
        };
        let pending = app.pr_pending(3).expect("plan");
        assert_eq!(pending.review_comments.len(), 1);
        assert_eq!(pending.review_comments[0].body, "claimed by the human");
        assert!(pending.comment_ids.contains(&human_id));
    }

    #[test]
    fn claiming_all_comments_makes_a_submit_carry_them() {
        let fixture = standard_fixture();
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    43\n}\n");
        fixture.stage("src/lib.rs");
        fixture.commit_all("bump");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(3, &base, &head);

        app.handle_mcp(crate::mcp::McpRequestKind::AddComment {
            file: "src/lib.rs".to_owned(),
            line: 2,
            line_end: None,
            body: "agent found this".to_owned(),
            as_human: false,
            outside_diff: false,
            review: None,
        });
        let pending = app.pr_pending(3).expect("plan");
        assert!(
            pending.review_comments.is_empty(),
            "withheld before claiming"
        );

        app.claim_all_comments();

        let pending = app.pr_pending(3).expect("plan");
        assert_eq!(pending.review_comments.len(), 1);
        assert_eq!(pending.review_comments[0].body, "agent found this");
        assert_eq!(pending.agent_withheld, 0);
    }

    #[test]
    fn a_walkthrough_comment_is_never_queued_for_posting_to_the_pr() {
        let fixture = standard_fixture();
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    43\n}\n");
        fixture.stage("src/lib.rs");
        fixture.commit_all("bump");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        crate::test_support::seat_walkthrough(
            &mut app,
            "tour",
            &[("The answer", Some("src/lib.rs#answer"), "why 43")],
        );
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(3, &base, &head);
        let source = ReviewSource::pr(3);
        app.review.session_for_mut(&source).add_comment(
            Anchor {
                file: "src/lib.rs".into(),
                line: Some(2),
                line_end: None,
                on_old_side: false,
                line_text: None,
                on_file: false,
            },
            "reviewer",
            "why 43?",
        );

        app.queue_pr_review(3, ReviewVerdict::Comment, "");

        let posted: Vec<String> = app
            .pending_pr_posts
            .iter()
            .flat_map(|post| match post {
                PrPost::Review { review, .. } => {
                    review.comments.iter().map(|c| c.body.clone()).collect()
                }
                PrPost::Reply { body, .. } => vec![body.clone()],
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(
            posted,
            vec!["why 43?".to_owned()],
            "only the PR's own comment is queued, never the walkthrough's stop"
        );
    }

    /// Publishing a comment deletes the local copy once the forge acks it, so
    /// a reply that was never posted has to survive the handover.
    #[test]
    fn a_withheld_agent_reply_survives_publishing_its_parent() {
        let fixture = standard_fixture();
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    43\n}\n");
        fixture.stage("src/lib.rs");
        fixture.commit_all("bump");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(3, &base, &head);
        let source = ReviewSource::pr(3);
        let session = app.review.session_for_mut(&source);
        let local = session
            .add_comment(
                Anchor {
                    file: "src/lib.rs".into(),
                    line: Some(2),
                    line_end: None,
                    on_old_side: false,
                    line_text: None,
                    on_file: false,
                },
                "reviewer",
                "why 43?",
            )
            .id
            .clone();
        session.reply(&local, crate::mcp::AGENT_AUTHOR, "because tests say so");

        app.queue_pr_review(3, ReviewVerdict::Comment, "");
        let post = app.pending_pr_posts.remove(0);
        app.handle(crate::event::AppEvent::PrPosted {
            post: Box::new(post),
            result: Ok(None),
        });
        assert!(
            !app.review.session_for(&source).comments.is_empty(),
            "the ack must not delete a comment still holding withheld text"
        );

        // the forge hands the comment back; the held reply moves onto its copy
        app.handle(crate::event::AppEvent::PrComments {
            number: 3,
            comments: vec![PrComment {
                id: "900".into(),
                path: "src/lib.rs".into(),
                line: Some(2),
                start_line: None,
                new_side: true,
                body: "why 43?".into(),
                author: "reviewer".into(),
                reply_to: None,
                thread_id: Some("T_a".into()),
                resolved: false,
                at: 5,
            }],
            pr: Some(crate::ci::PullRequest {
                number: 3,
                title: "t".into(),
                url: None,
                base_ref: "main".into(),
                head_ref: "feat".into(),
                head_oid: head.clone(),
                author: "reviewer".into(),
            }),
        });
        let comments = &app.review.session_for(&source).comments;
        assert_eq!(comments.len(), 1, "no duplicate of the published comment");
        assert_eq!(
            comments[0]
                .replies
                .iter()
                .map(|r| &r.body)
                .collect::<Vec<_>>(),
            vec!["because tests say so"],
            "the agent's reply rode across the handover"
        );
    }

    #[test]
    fn commenting_in_place_queues_a_forge_post() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let fixture = standard_fixture();
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    43\n}\n");
        fixture.stage("src/lib.rs");
        fixture.commit_all("bump");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(3, &base, &head);
        assert!(app.diff.is_some());
        // a forge sync landing before the comment must not disturb posting
        app.sync_pr_comments(
            3,
            &[PrComment {
                id: "55".into(),
                path: "src/lib.rs".into(),
                line: Some(1),
                new_side: true,
                body: "remote".into(),
                author: "alice".into(),
                reply_to: None,
                start_line: None,
                thread_id: None,
                resolved: false,
                at: 1,
            }],
        );
        let press = |app: &mut App, code: KeyCode| {
            app.handle(crate::event::AppEvent::Key(KeyEvent::new(
                code,
                KeyModifiers::NONE,
            )));
        };
        press(&mut app, KeyCode::Char('l'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('c'));
        assert!(app.composer_open(), "the composer opens in place");
        for ch in "ship it".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        press(&mut app, KeyCode::Enter);
        assert!(
            app.pending_pr_posts.is_empty(),
            "comments stack locally until the review is submitted"
        );
        press(&mut app, KeyCode::Char('S'));
        assert!(
            matches!(
                app.modal,
                Some(crate::app::Modal::ReviewVerdict { number: 3, .. })
            ),
            "S opens the verdict picker: {:?}",
            app.modal
        );
        // approve, add a summary body, submit
        press(&mut app, KeyCode::Char('a'));
        assert!(
            matches!(app.modal, Some(crate::app::Modal::Input { .. })),
            "verdict leads to the summary prompt"
        );
        for ch in "lgtm".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.pending_pr_posts.len(), 1);
        let PrPost::Review { review, .. } = &app.pending_pr_posts[0] else {
            panic!("expected a review post: {:?}", app.pending_pr_posts);
        };
        assert_eq!(review.verdict, ReviewVerdict::Approve);
        assert_eq!(review.body, "lgtm");
        assert_eq!(review.comments.len(), 1);
        assert_eq!(review.comments[0].body, "ship it");
    }

    #[test]
    fn an_approval_needs_no_pending_comments_and_an_empty_summary_submits() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        app.pr_ranges.insert(4, (head.clone(), head));
        let press = |app: &mut App, code: KeyCode| {
            app.handle(crate::event::AppEvent::Key(KeyEvent::new(
                code,
                KeyModifiers::NONE,
            )));
        };
        app.pr_review_verdict_chosen(4, ReviewVerdict::Approve);
        assert!(
            matches!(app.modal, Some(crate::app::Modal::Input { .. })),
            "summary prompt opens"
        );
        press(&mut app, KeyCode::Enter);
        let PrPost::Review { review, .. } = &app.pending_pr_posts[0] else {
            panic!("expected a review post: {:?}", app.pending_pr_posts);
        };
        assert_eq!(review.verdict, ReviewVerdict::Approve);
        assert!(review.body.is_empty());
        assert!(review.comments.is_empty());
    }

    #[test]
    fn request_changes_with_nothing_to_say_is_rejected() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        app.pr_ranges.insert(4, (head.clone(), head));
        app.queue_pr_review(4, ReviewVerdict::RequestChanges, "");
        assert!(app.pending_pr_posts.is_empty());
        let message = app.message.clone().expect("message");
        assert!(message.text.contains("needs a summary"), "{message:?}");
    }

    #[test]
    fn next_comment_then_reply_opens_the_composer_in_a_pr_view() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let fixture = crate::test_support::Fixture::new();
        fixture.write("app.py", "def greet(name):\n    return f\"hello {name}\"\n");
        fixture.stage("app.py");
        fixture.commit_all("initial");
        fixture.write("app.py", "def greet(name):\n    return f\"hi {name}!\"\n");
        fixture.stage("app.py");
        fixture.commit_all("tweak");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head");
        let base = app.review.vcs.resolve("HEAD~1").expect("base");
        app.open_pr_diff(9, &base, &head);
        app.sync_pr_comments(
            9,
            &[PrComment {
                id: "70".into(),
                path: "app.py".into(),
                line: Some(2),
                new_side: true,
                body: "hm?".into(),
                author: "alice".into(),
                reply_to: None,
                start_line: None,
                thread_id: None,
                resolved: false,
                at: 1,
            }],
        );
        if let Some(diff) = app.diff.as_mut() {
            diff.ensure_rows(&app.review);
        }
        let press = |app: &mut App, code: KeyCode| {
            app.handle(crate::event::AppEvent::Key(KeyEvent::new(
                code,
                KeyModifiers::NONE,
            )));
        };
        press(&mut app, KeyCode::Char('}'));
        press(&mut app, KeyCode::Char('r'));
        let kinds: Vec<String> = app
            .diff
            .as_ref()
            .map(|d| {
                d.rows()
                    .iter()
                    .map(|r| format!("{r:?}").chars().take(30).collect())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            app.composer_open(),
            "reply composer after }}+r; cursor={:?} rows={kinds:?}",
            app.diff.as_ref().map(|d| d.cursor)
        );
    }

    #[test]
    fn a_moved_pr_head_queues_a_refetch_and_a_matching_head_does_not() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        app.pr_ranges.insert(5, ("base".into(), head.clone()));
        let pr = crate::ci::PullRequest {
            number: 5,
            title: "t".into(),
            url: None,
            base_ref: "main".into(),
            head_ref: "feat/x".into(),
            head_oid: head.clone(),
            author: "alice".into(),
        };
        app.on_pr_head_seen(&pr);
        assert!(app.pending_git.is_none(), "same head: nothing to do");

        let moved = crate::ci::PullRequest {
            head_oid: "1111111111111111111111111111111111111111".into(),
            ..pr
        };
        app.on_pr_head_seen(&moved);
        let git = app.pending_git.take().expect("refetch queued");
        assert!(
            git.argv.iter().any(|a| a == "refs/pull/5/head"),
            "{:?}",
            git.argv
        );
        assert!(app.refresh_for(5).is_some());
        assert!(
            app.diff.is_none(),
            "an off-screen PR leaves the screen alone"
        );
        // a second sighting while the fetch is pending must not re-queue
        app.on_pr_head_seen(&moved);
        assert!(app.pending_git.is_none(), "fetch already in flight");

        app.pr_ranges.insert(6, ("base".into(), head));
        app.on_pr_head_seen(&crate::ci::PullRequest { number: 6, ..moved });
        assert!(app.pending_git.is_some(), "another PR refreshes alongside");
    }

    #[test]
    fn an_off_screen_pr_whose_new_head_is_local_moves_its_range_in_place() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        app.pr_ranges.insert(5, ("base".into(), "old".into()));
        app.source_models
            .insert(ReviewSource::pr(5).key(), std::sync::Arc::default());
        let pr = crate::ci::PullRequest {
            head_oid: head.clone(),
            ..crate::app::pr_page::tests::pr(5)
        };
        app.on_pr_head_seen(&pr);
        assert_eq!(
            app.pr_ranges.get(&5).map(|(_, h)| h.as_str()),
            Some(head.as_str())
        );
        assert!(
            app.source_models.is_empty(),
            "the stale agent model is dropped"
        );
        assert!(app.pending_git.is_none() && app.diff.is_none());
    }

    /// A force-push reopens the PR unattended, so we find the cursor's row by
    /// identity.
    #[test]
    fn reopening_a_pr_after_a_force_push_keeps_the_cursor_on_its_own_row() {
        use std::fmt::Write as _;

        let fixture = crate::test_support::Fixture::new();
        let mut base = String::new();
        for i in 1..=30 {
            writeln!(base, "line {i}").expect("write");
        }
        fixture.write("a.py", &base);
        fixture.stage("a.py");
        fixture.commit_all("base");
        // two edits far enough apart to land in separate hunks
        let head1 = base
            .replace("line 5\n", "five\n")
            .replace("line 25\n", "twentyfive\n");
        fixture.write("a.py", &head1);
        fixture.stage("a.py");
        fixture.commit_all("head1");

        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head1_oid = app.review.vcs.resolve("HEAD").expect("head1 oid");
        let base_oid = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(1, &base_oid, &head1_oid);

        let target_row = |app: &App| {
            let diff = app.diff.as_ref().unwrap();
            let model = diff.model(&app.review);
            diff.rows().iter().position(|r| {
                let crate::app::DiffRow::Line { file, hunk, line } = r else {
                    return false;
                };
                model.files[*file].hunks[*hunk].lines[*line].text == "line 22"
            })
        };
        let row = target_row(&app).expect("a context row of the second hunk");
        app.diff.as_mut().unwrap().cursor = row;

        // a force-push: the first edit is reverted, so the second (the one
        // the cursor sits in) becomes the file's only hunk
        let head2 = base.replace("line 25\n", "twentyfive\n");
        fixture.write("a.py", &head2);
        fixture.stage("a.py");
        fixture.commit_all("head2");
        let head2_oid = app.review.vcs.resolve("HEAD").expect("head2 oid");
        app.open_pr_diff(1, &base_oid, &head2_oid);

        assert_eq!(
            Some(app.diff.as_ref().unwrap().cursor),
            target_row(&app),
            "the cursor followed its own row to the hunk's new index, not \
             whatever now sits at the old one"
        );
    }

    #[test]
    fn submit_ack_and_resync_round_trip() {
        let fixture = standard_fixture();
        fixture.write("src/lib.rs", "pub fn answer() -> u32 {\n    43\n}\n");
        fixture.stage("src/lib.rs");
        fixture.commit_all("bump");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.open_pr_diff(3, &base, &head);
        let source = ReviewSource::pr(3);
        let single = Anchor {
            file: "src/lib.rs".into(),
            line: Some(2),
            line_end: None,
            on_old_side: false,
            line_text: None,
            on_file: false,
        };
        let range = Anchor {
            file: "src/lib.rs".into(),
            line: Some(1),
            line_end: Some(3),
            on_old_side: false,
            line_text: None,
            on_file: false,
        };
        {
            let session = app.review.session_for_mut(&source);
            session.add_comment(single, "me", "lab single comment");
            session.add_comment(range, "me", "lab range comment");
        }
        app.queue_pr_review(3, ReviewVerdict::Comment, "lab review body");
        assert_eq!(app.pending_pr_posts.len(), 1);
        let post = app.pending_pr_posts.remove(0);
        let flow = app.handle(crate::event::AppEvent::PrPosted {
            post: Box::new(post),
            result: Ok(None),
        });
        assert!(matches!(flow, crate::app::Flow::Continue));
        assert!(
            app.review.session_for(&source).comments.is_empty(),
            "locals handed to the forge"
        );
        let listing = vec![
            PrComment {
                id: "900".into(),
                path: "src/lib.rs".into(),
                line: Some(2),
                start_line: None,
                new_side: true,
                body: "lab single comment".into(),
                author: "me".into(),
                reply_to: None,
                thread_id: Some("T_a".into()),
                resolved: false,
                at: 5,
            },
            PrComment {
                id: "901".into(),
                path: "src/lib.rs".into(),
                line: Some(3),
                start_line: Some(1),
                new_side: true,
                body: "lab range comment".into(),
                author: "me".into(),
                reply_to: None,
                thread_id: Some("T_b".into()),
                resolved: false,
                at: 6,
            },
        ];
        let pr = crate::ci::PullRequest {
            number: 3,
            title: "t".into(),
            url: None,
            base_ref: "main".into(),
            head_ref: "feat".into(),
            head_oid: head.clone(),
            author: "me".into(),
        };
        app.handle(crate::event::AppEvent::PrComments {
            number: 3,
            comments: listing,
            pr: Some(pr),
        });
        let session = app.review.session_for(&source);
        assert_eq!(session.comments.len(), 2, "forge copies imported");
        assert!(session.comments.iter().all(|c| c.remote_id.is_some()));
        let ranged = session
            .comments
            .iter()
            .find(|c| c.body == "lab range comment")
            .expect("range comment");
        assert_eq!(ranged.anchor.line, Some(1));
        assert_eq!(ranged.anchor.line_end, Some(3));
    }

    #[test]
    fn a_forge_without_resolution_keeps_the_local_resolve() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        app.ci_remotes = vec![super::super::CiRemote {
            name: "origin".into(),
            detected: crate::ci::Detected {
                kind: crate::ci::ProviderKind::Forgejo,
                host: Some("forge.example.com".into()),
            },
            url: None,
        }];
        let listing = [PrComment {
            id: "100".into(),
            path: "app.txt".into(),
            line: Some(2),
            new_side: true,
            body: "remote root".into(),
            author: "alice".into(),
            reply_to: None,
            start_line: None,
            thread_id: Some("500".into()),
            resolved: false,
            at: 10,
        }];
        app.sync_pr_comments(7, &listing);
        let source = ReviewSource::pr(7);
        let id = app.review.session_for(&source).comments[0].id.clone();
        // the toggle queues nothing where the forge can't be told
        assert!(app.queue_pr_resolve(7, &id, true));
        assert!(app.pending_pr_posts.is_empty());
        app.review.session_for_mut(&source).resolve(&id);
        // the forge reports every thread open, so the next poll must not
        // read that as "someone unresolved it"
        app.sync_pr_comments(7, &listing);
        assert_eq!(
            app.review.session_for(&source).comments[0].status,
            CommentStatus::Resolved
        );
    }

    #[test]
    fn sync_keeps_local_replies_and_status_on_forge_roots() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let listing = [PrComment {
            id: "100".into(),
            path: "app.txt".into(),
            line: Some(2),
            new_side: true,
            body: "remote root".into(),
            author: "alice".into(),
            reply_to: None,
            start_line: None,
            thread_id: None,
            resolved: false,
            at: 10,
        }];
        app.sync_pr_comments(7, &listing);
        let source = ReviewSource::pr(7);
        {
            let session = app.review.session_for_mut(&source);
            let id = session.comments[0].id.clone();
            session.reply(&id, "me", "local reply not yet sent");
            session.comments[0].status = CommentStatus::Resolved;
        }
        // the next poll returns the same listing: the unsent reply must
        // survive, and the stale local Resolved yields to the forge's Open
        app.sync_pr_comments(7, &listing);
        let session = app.review.session_for(&source);
        assert_eq!(session.comments.len(), 1);
        assert_eq!(session.comments[0].status, CommentStatus::Open);
        assert_eq!(session.comments[0].replies.len(), 1);
        assert_eq!(
            session.comments[0].replies[0].body,
            "local reply not yet sent"
        );

        // a flip still in flight must survive the poll, in either direction
        {
            let session = app.review.session_for_mut(&source);
            session.comments[0].status = CommentStatus::Resolved;
        }
        let id = app.review.session_for(&source).comments[0].id.clone();
        app.pr_posts_inflight.insert(format!("res-{id}-true"));
        app.sync_pr_comments(7, &listing);
        assert_eq!(
            app.review.session_for(&source).comments[0].status,
            CommentStatus::Resolved
        );
        app.pr_posts_inflight.clear();

        // the forge still says resolved while our unresolve is in flight
        let resolved_listing = [PrComment {
            resolved: true,
            thread_id: Some("T_1".into()),
            ..listing[0].clone()
        }];
        {
            let session = app.review.session_for_mut(&source);
            session.comments[0].status = CommentStatus::Open;
        }
        app.pr_posts_inflight.insert(format!("res-{id}-false"));
        app.sync_pr_comments(7, &resolved_listing);
        assert_eq!(
            app.review.session_for(&source).comments[0].status,
            CommentStatus::Open,
            "in-flight unresolve survives a stale poll"
        );
    }

    #[test]
    fn forge_resolved_threads_import_resolved_and_r_toggles_back() {
        let fixture = standard_fixture();
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        app.pr_ranges.insert(7, (head.clone(), head));
        app.sync_pr_comments(
            7,
            &[PrComment {
                id: "100".into(),
                path: "app.txt".into(),
                line: Some(2),
                new_side: true,
                body: "remote root".into(),
                author: "alice".into(),
                reply_to: None,
                start_line: None,
                thread_id: Some("T_1".into()),
                resolved: true,
                at: 10,
            }],
        );
        let source = ReviewSource::pr(7);
        assert_eq!(
            app.review.session_for(&source).comments[0].status,
            CommentStatus::Resolved,
            "forge resolution imports"
        );
        // reopening queues an unresolve against the mapped thread
        app.queue_pr_resolve(7, "remote-100", false);
        let PrPost::Resolve {
            thread_id,
            resolved,
            ..
        } = &app.pending_pr_posts[0]
        else {
            panic!("expected a resolve post: {:?}", app.pending_pr_posts);
        };
        assert_eq!(thread_id, "T_1");
        assert!(!resolved);
    }

    #[test]
    fn sync_maps_threads_and_posting_stamps_remote_ids() {
        let fixture = standard_fixture();
        // a second commit so the PR range carries files: an empty one opens no
        // review to post from
        fixture.commit_all("pr head");
        let mut app = App::new(fixture.review(), LoadedConfig::default());
        let head = app.review.vcs.resolve("HEAD").expect("head oid");
        let base = app.review.vcs.resolve("HEAD~1").expect("base oid");
        app.pr_ranges.insert(7, (base.clone(), head.clone()));

        app.sync_pr_comments(
            7,
            &[
                PrComment {
                    id: "100".into(),
                    path: "app.txt".into(),
                    line: Some(2),
                    new_side: true,
                    body: "remote root".into(),
                    author: "alice".into(),
                    reply_to: None,
                    start_line: None,
                    thread_id: None,
                    resolved: false,
                    at: 10,
                },
                PrComment {
                    id: "101".into(),
                    path: "app.txt".into(),
                    line: Some(2),
                    new_side: true,
                    body: "remote reply".into(),
                    author: "bob".into(),
                    start_line: None,
                    thread_id: None,
                    resolved: false,
                    reply_to: Some("100".into()),
                    at: 11,
                },
            ],
        );
        let source = ReviewSource::pr(7);
        {
            let session = app.review.session_for(&source);
            assert_eq!(session.comments.len(), 1);
            assert_eq!(session.comments[0].remote_id.as_deref(), Some("100"));
            assert_eq!(session.comments[0].replies.len(), 1);
            assert_eq!(session.comments[0].author, "alice");
        }

        // a local comment on the PR source queues exactly one outbound post
        let anchor = Anchor {
            file: "app.txt".into(),
            line: Some(3),
            line_end: None,
            on_old_side: false,
            line_text: None,
            on_file: false,
        };
        let local_id = app
            .review
            .session_for_mut(&source)
            .add_comment(anchor, "me", "needs work")
            .id
            .clone();
        app.open_pr_diff(7, &base, &head);
        assert!(app.diff.is_some(), "the PR diff view opened");
        app.queue_pr_review(7, ReviewVerdict::Comment, "");
        assert_eq!(app.pending_pr_posts.len(), 1);
        app.queue_pr_review(7, ReviewVerdict::Comment, "");
        assert_eq!(
            app.pending_pr_posts.len(),
            1,
            "inflight set blocks re-queue"
        );

        // a successful submit hands the comment to the forge: the local copy
        // goes away and the immediate resync is queued
        let post = app.pending_pr_posts.remove(0);
        app.on_pr_posted(&post, Ok(None));
        let session = app.review.session_for(&source);
        assert!(session.comments.iter().all(|c| c.id != local_id));
        assert!(matches!(
            app.pending_ci,
            Some(crate::app::CiRequest::PrComments(7))
        ));
    }
}
