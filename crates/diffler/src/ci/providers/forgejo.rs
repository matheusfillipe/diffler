//! Forgejo and Codeberg over their GitHub-shaped REST API, fetched with `curl`.
//! A public repo needs no token; a PAT comes from the environment.

use std::collections::HashMap;

use async_trait::async_trait;
use serde::Deserialize;

use crate::ci::error::{CiError, Result, parse_json};
use crate::ci::exec::CommandRunner;
use crate::ci::filter::{PrFilter, PrPreset};
use crate::ci::model::{
    CiJob, CiRun, JobId, JobStatus, Label, ListedPr, LogChunk, PrComment, PrConversation, PrNote,
    PrState, PrSummary, PrVerdict, PullRequest, ReviewerCandidate, RunDetail, RunExtras, RunId,
    reviewers_from,
};
use crate::ci::provider::{
    ForgeProvider, NewPrComment, NewPrNote, NewPrReview, ProviderKind, ReviewVerdict,
};

pub struct ForgejoProvider {
    runner: Box<dyn CommandRunner>,
    /// `None` when no host resolved; every call then fails, so the token never
    /// reaches a guessed host.
    host: Option<String>,
    /// `owner/name`.
    repo: String,
    token: Option<String>,
    branch: Option<String>,
}

impl ForgejoProvider {
    pub fn new(
        runner: Box<dyn CommandRunner>,
        host: Option<String>,
        repo: String,
        token: Option<String>,
        branch: Option<String>,
    ) -> Self {
        Self {
            runner,
            host,
            repo,
            token,
            branch,
        }
    }

    async fn get(&self, path: &str) -> Result<String> {
        self.call(path, &[]).await
    }

    async fn post(&self, path: &str, body: &serde_json::Value) -> Result<String> {
        self.send("POST", path, body).await
    }

    /// Unparsed, so a caller expecting an empty 204 can drop it.
    async fn send(&self, verb: &str, path: &str, body: &serde_json::Value) -> Result<String> {
        self.call(
            path,
            &[
                "-X".to_owned(),
                verb.to_owned(),
                "-H".to_owned(),
                "Content-Type: application/json".to_owned(),
                "--data-binary".to_owned(),
                body.to_string(),
            ],
        )
        .await
    }

    /// The session keeps exactly what comes back, so we read every page: one
    /// left unread would delete its comments from the review.
    async fn reviews(&self, number: u64) -> Result<Vec<ReviewItem>> {
        let mut reviews: Vec<ReviewItem> = Vec::new();
        for page in 1.. {
            let raw = self
                .get(&format!(
                    "pulls/{number}/reviews?limit={PAGE_SIZE}&page={page}"
                ))
                .await?;
            let batch: Vec<ReviewItem> = parse_json("pr reviews", &raw)?;
            let full = batch.len() >= PAGE_SIZE;
            reviews.extend(batch);
            if !full {
                break;
            }
        }
        Ok(reviews)
    }

    /// The endpoint takes no `page` or `limit`, so one call returns every comment.
    async fn issue_comments(&self, number: u64) -> Result<Vec<IssueCommentItem>> {
        let raw = self.get(&format!("issues/{number}/comments")).await?;
        parse_json("pr issue comments", &raw)
    }

    /// Forgejo has no per-comment endpoint, so we read the PR's comments and pick the row.
    async fn find_pr_comment(&self, number: u64, remote_id: &str) -> Result<PrComment> {
        self.pr_comments(number)
            .await?
            .into_iter()
            .find(|comment| comment.id == remote_id)
            .ok_or_else(|| CiError::NotFound(format!("comment {remote_id} on PR #{number}")))
    }

    async fn call(&self, path: &str, extra: &[String]) -> Result<String> {
        self.request(&format!("repos/{}/{path}", self.repo), extra)
            .await
    }

    /// The signed-in user's login, which needs a token.
    async fn my_login(&self) -> Result<String> {
        let raw = self.request("user", &[]).await?;
        let user: ForgejoUser = parse_json("forgejo user", &raw)?;
        Ok(user.login)
    }

    /// `api_path` is relative to `/api/v1/`.
    async fn request(&self, api_path: &str, extra: &[String]) -> Result<String> {
        let host = self
            .host
            .as_deref()
            .ok_or_else(|| CiError::NotFound("no Forgejo host configured".to_owned()))?;
        let mut args = vec![
            "-sS".to_owned(),
            // keeps a 422's reason, which lives in the response body
            "--fail-with-body".to_owned(),
            "--max-time".to_owned(),
            "20".to_owned(),
            "-H".to_owned(),
            "Accept: application/json".to_owned(),
        ];
        if let Some(token) = &self.token {
            args.push("-H".to_owned());
            args.push(format!("Authorization: token {token}"));
        }
        args.extend_from_slice(extra);
        args.push(format!("https://{host}/api/v1/{api_path}"));
        // the status bar renders a failed exec's argv, so we mask the token
        self.runner.run("curl", &args).await.map_err(|err| {
            let Some(token) = &self.token else { return err };
            match err {
                CiError::Exec { cmd, message } => CiError::Exec {
                    cmd: cmd.replace(token.as_str(), "***"),
                    message: message.replace(token.as_str(), "***"),
                },
                other => other,
            }
        })
    }
}

#[async_trait]
impl ForgeProvider for ForgejoProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Forgejo
    }

    async fn list_runs(&self, limit: usize) -> Result<Vec<CiRun>> {
        let body = self.get(&format!("actions/runs?limit={limit}")).await?;
        let resp: RunsResponse = parse_json("forgejo runs", &body)?;
        Ok(resp
            .workflow_runs
            .into_iter()
            .map(RunItem::into_run)
            .filter(|run| {
                self.branch
                    .as_deref()
                    .is_none_or(|branch| run.branch == branch)
            })
            .collect())
    }

    async fn run_detail(&self, run: &RunId) -> Result<RunDetail> {
        let found = self
            .list_runs(50)
            .await?
            .into_iter()
            .find(|r| &r.id == run)
            .ok_or_else(|| CiError::NotFound(format!("run {}", run.0)))?;
        // Forgejo has no run-jobs endpoint: a run's jobs are the tasks sharing its run number
        let body = self.get("actions/tasks?limit=50").await?;
        let tasks: TasksResponse = parse_json("forgejo tasks", &body)?;
        let jobs: Vec<CiJob> = tasks
            .workflow_runs
            .iter()
            .filter(|t| t.run_number.map(|n| n.to_string()).as_deref() == Some(run.0.as_str()))
            .map(|t| CiJob {
                id: JobId(t.id.to_string()),
                name: t.name.clone(),
                status: map_status(&t.status, t.conclusion.as_deref()),
                // Forgejo's task list carries no timings
                duration_secs: None,
                needs: Vec::new(),
                // with no workflow YAML to fold them, each matrix leg is its own node
                legs: Vec::new(),
            })
            .collect();
        Ok(RunDetail { run: found, jobs })
    }

    async fn job_log(&self, _run: &RunId, _job: &JobId, _offset: u64) -> Result<LogChunk> {
        Err(CiError::Unsupported("forgejo job logs"))
    }

    async fn run_extras(&self, _run: &RunId) -> Result<RunExtras> {
        Ok(RunExtras::default())
    }

    /// The pulls endpoint filters by little beyond state, so we filter the
    /// newest open page ourselves.
    async fn list_prs(&self, filter: &PrFilter) -> Result<Vec<ListedPr>> {
        if let Some(what) = filter.declined_by(ProviderKind::Forgejo) {
            return Err(CiError::Unsupported(what));
        }
        let me = match filter.preset {
            PrPreset::Review | PrPreset::Mine => Some(self.my_login().await?),
            PrPreset::All | PrPreset::Involves => None,
        };
        let raw = self.get("pulls?state=open&limit=50").await?;
        let pulls: Vec<PullItem> = parse_json("pr list", &raw)?;
        Ok(pulls
            .into_iter()
            .filter(|pull| pull.matches(filter, me.as_deref()))
            .map(PullItem::into_listed)
            .collect())
    }

    async fn create_pr(&self, new: &crate::ci::NewPullRequest) -> Result<PullRequest> {
        // Forgejo marks a draft with a WIP: title prefix
        let title = if new.draft {
            format!("WIP: {}", new.title)
        } else {
            new.title.clone()
        };
        let payload = serde_json::json!({
            "base": new.base,
            "head": new.head,
            "title": title,
            "body": new.body,
        });
        let raw = self.post("pulls", &payload).await?;
        let pull: PullItem = parse_json("pr create", &raw)?;
        Ok(pull.into_pr())
    }

    async fn pr(&self, number: u64) -> Result<PullRequest> {
        let raw = self.get(&format!("pulls/{number}")).await?;
        let pull: PullItem = parse_json("pr", &raw)?;
        Ok(pull.into_pr())
    }

    async fn pr_conversation(&self, number: u64) -> Result<PrConversation> {
        let raw = self.get(&format!("pulls/{number}")).await?;
        let pull: PullItem = parse_json("pr", &raw)?;
        let (comments, reviews) =
            futures_util::future::join(self.issue_comments(number), self.reviews(number)).await;
        let mut reviews = reviews?;
        // a request row has no `submitted_at`, so we order by id, which Forgejo assigns in turn
        reviews.sort_by_key(|review| review.id);
        let reviewers = review_standing(&pull.user.login, &reviews);
        let comments = comments?.into_iter().map(IssueCommentItem::into_note);
        let mut notes: Vec<PrNote> = comments
            .chain(reviews.into_iter().filter_map(ReviewItem::into_note))
            .collect();
        notes.sort_by_key(|note| note.at);
        let mut conversation = pull.into_conversation(notes);
        conversation.reviewers = reviewers;
        Ok(conversation)
    }

    async fn post_pr_note(&self, new: &NewPrNote) -> Result<()> {
        self.post(
            &format!("issues/{}/comments", new.number),
            &serde_json::json!({ "body": new.quoted_body() }),
        )
        .await
        .map(|_| ())
    }

    async fn reviewer_candidates(&self, _number: u64) -> Result<Vec<ReviewerCandidate>> {
        let raw = self.get("reviewers").await?;
        let users: Vec<ForgejoUser> = parse_json("reviewers", &raw)?;
        Ok(users
            .into_iter()
            .map(|user| ReviewerCandidate {
                login: user.login,
                suggested: false,
            })
            .collect())
    }

    async fn request_reviewer(&self, number: u64, login: &str) -> Result<()> {
        self.post(
            &format!("pulls/{number}/requested_reviewers"),
            &serde_json::json!({ "reviewers": [login] }),
        )
        .await
        .map(|_| ())
    }

    async fn pr_comments(&self, number: u64) -> Result<Vec<PrComment>> {
        let reviews = self.reviews(number).await?;
        // a `REQUEST_REVIEW` row is a review request
        let paths: Vec<String> = reviews
            .iter()
            .filter(|review| review.comments_count > 0 && review.state != "REQUEST_REVIEW")
            .flat_map(|review| {
                let pages = review.comments_count.div_ceil(PAGE_SIZE as u64).max(1);
                (1..=pages)
                    .map(move |page| {
                        format!(
                            "pulls/{number}/reviews/{}/comments?limit={PAGE_SIZE}&page={page}",
                            review.id
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut items = Vec::new();
        // we fetch reviews concurrently, since serial calls stall the pane
        for page in futures_util::future::join_all(paths.iter().map(|path| self.get(path))).await {
            let page: Vec<ReviewCommentItem> = parse_json("pr review comments", &page?)?;
            items.extend(page);
        }
        Ok(into_threads(items))
    }

    async fn post_pr_comment(&self, new: &NewPrComment) -> Result<PrComment> {
        let line = new
            .line
            .ok_or(CiError::Unsupported("whole-file comments on Forgejo"))?;
        let payload = serde_json::json!({
            "event": "COMMENT",
            "commit_id": new.head_oid,
            "comments": [anchored(&new.path, &new.body, line, new.start_line, new.new_side)],
        });
        let raw = self
            .post(&format!("pulls/{}/reviews", new.number), &payload)
            .await?;
        // the submit answers with the review, so we fetch the comment it created
        let review: ReviewItem = parse_json("pr review", &raw)?;
        let raw = self
            .get(&format!(
                "pulls/{}/reviews/{}/comments",
                new.number, review.id
            ))
            .await?;
        let items: Vec<ReviewCommentItem> = parse_json("pr review comments", &raw)?;
        items
            .into_iter()
            .next()
            .map(ReviewCommentItem::into_comment)
            .ok_or_else(|| CiError::NotFound("the posted comment".to_owned()))
    }

    async fn reply_pr_comment(
        &self,
        number: u64,
        remote_id: &str,
        body: &str,
    ) -> Result<PrComment> {
        let parent = self.find_pr_comment(number, remote_id).await?;
        let (review, line) = (parent.thread_id.clone(), parent.line);
        let (Some(review), Some(line)) = (review, line) else {
            return Err(CiError::NotFound(format!(
                "an anchored thread for comment {remote_id}"
            )));
        };
        // a thread has no handle of its own: a reply is a new comment on the
        // parent's review repeating the parent's anchor
        let payload = anchored(&parent.path, body, line, parent.start_line, parent.new_side);
        let raw = self
            .post(
                &format!("pulls/{number}/reviews/{review}/comments"),
                &payload,
            )
            .await?;
        let item: ReviewCommentItem = parse_json("pr comment reply", &raw)?;
        Ok(item.into_comment())
    }

    async fn submit_pr_review(&self, review: &NewPrReview) -> Result<()> {
        self.post(
            &format!("pulls/{}/reviews", review.number),
            &review_payload(review)?,
        )
        .await
        .map(|_| ())
    }

    async fn update_pr_comment(&self, _number: u64, remote_id: &str, body: &str) -> Result<()> {
        self.send(
            "PATCH",
            &format!("issues/comments/{remote_id}"),
            &serde_json::json!({ "body": body }),
        )
        .await
        .map(|_| ())
    }

    async fn delete_pr_comment(&self, number: u64, remote_id: &str) -> Result<()> {
        let comment = self.find_pr_comment(number, remote_id).await?;
        let review = comment
            .thread_id
            .ok_or_else(|| CiError::NotFound(format!("the review owning comment {remote_id}")))?;
        // `DELETE /issues/comments/{id}` answers 204 and leaves a code comment
        // in place; the review-scoped route removes it
        self.call(
            &format!("pulls/{number}/reviews/{review}/comments/{remote_id}"),
            &["-X".to_owned(), "DELETE".to_owned()],
        )
        .await
        .map(|_| ())
    }

    async fn current_pr(&self) -> Result<Option<PullRequest>> {
        let Some(branch) = &self.branch else {
            return Ok(None);
        };
        let raw = self.get("pulls?state=open&limit=50").await?;
        // a malformed response is an error, so it never reads as a PR-less branch
        let pulls: Vec<PullItem> = parse_json("pr list", &raw)?;
        Ok(pulls
            .into_iter()
            .find(|p| p.head.r#ref == *branch)
            .map(PullItem::into_pr))
    }
}

#[derive(Deserialize)]
struct PullItem {
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    html_url: String,
    head: PullSide,
    base: PullSide,
    #[serde(default)]
    user: ForgejoUser,
    #[serde(default)]
    body: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    merged: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    labels: Vec<LabelItem>,
    /// Forgejo sends `null` when nobody is asked.
    #[serde(default)]
    requested_reviewers: Option<Vec<ForgejoUser>>,
    additions: Option<u64>,
    deletions: Option<u64>,
    changed_files: Option<u64>,
    comments: Option<u64>,
    #[serde(default)]
    updated_at: String,
}

#[derive(Deserialize)]
struct LabelItem {
    name: String,
    #[serde(default)]
    color: String,
}

impl From<LabelItem> for Label {
    fn from(label: LabelItem) -> Self {
        Self::new(label.name, &label.color)
    }
}

#[derive(Deserialize)]
struct IssueCommentItem {
    id: u64,
    #[serde(default)]
    body: String,
    #[serde(default)]
    user: ForgejoUser,
    #[serde(default)]
    created_at: String,
}

impl IssueCommentItem {
    fn into_note(self) -> PrNote {
        PrNote {
            id: self.id.to_string(),
            author: self.user.login,
            body: self.body,
            at: epoch_secs(&self.created_at),
            verdict: None,
            thread_id: None,
            reply_to: None,
        }
    }
}

fn epoch_secs(iso: &str) -> u64 {
    parse_ts(iso)
        .and_then(|at| u64::try_from(at.unix_timestamp()).ok())
        .unwrap_or(0)
}

#[derive(Deserialize, Default)]
struct ForgejoUser {
    #[serde(default)]
    login: String,
}

impl PullItem {
    /// Older Forgejo marks a draft only with a WIP: title prefix.
    fn is_draft(&self) -> bool {
        self.draft || self.title.starts_with("WIP:")
    }

    /// `me` is the viewer's login, set when the preset needs it.
    fn matches(&self, filter: &PrFilter, me: Option<&str>) -> bool {
        let preset = match filter.preset {
            PrPreset::Review => self
                .requested_reviewers
                .iter()
                .flatten()
                .any(|user| Some(user.login.as_str()) == me),
            PrPreset::Mine => Some(self.user.login.as_str()) == me,
            PrPreset::All | PrPreset::Involves => true,
        };
        preset
            && filter.drafts.keeps(self.is_draft())
            && filter
                .label
                .as_ref()
                .is_none_or(|label| self.labels.iter().any(|l| l.name == *label))
            && filter
                .author
                .as_ref()
                .is_none_or(|author| self.user.login == *author)
    }

    fn into_listed(mut self) -> ListedPr {
        let summary = PrSummary {
            draft: self.is_draft(),
            additions: self.additions,
            deletions: self.deletions,
            comments: self.comments,
            labels: std::mem::take(&mut self.labels)
                .into_iter()
                .map(Label::from)
                .collect(),
            updated: epoch_secs(&self.updated_at),
            ..PrSummary::default()
        };
        ListedPr {
            pr: self.into_pr(),
            summary,
        }
    }

    fn into_conversation(mut self, notes: Vec<PrNote>) -> PrConversation {
        let draft = self.is_draft();
        let state = match self.state.as_str() {
            _ if self.merged => PrState::Merged,
            "closed" => PrState::Closed,
            _ if draft => PrState::Draft,
            _ => PrState::Open,
        };
        let body = std::mem::take(&mut self.body);
        let labels = std::mem::take(&mut self.labels)
            .into_iter()
            .map(Label::from)
            .collect();
        let (changed_files, additions, deletions) =
            (self.changed_files, self.additions, self.deletions);
        PrConversation {
            pr: self.into_pr(),
            body,
            state,
            labels,
            changed_files,
            additions,
            deletions,
            notes,
            reviewers: Vec::new(),
        }
    }

    fn into_pr(self) -> PullRequest {
        PullRequest {
            number: self.number,
            title: self.title,
            url: (!self.html_url.is_empty()).then_some(self.html_url),
            base_ref: self.base.r#ref,
            head_ref: self.head.r#ref,
            head_oid: self.head.sha,
            author: self.user.login,
        }
    }
}

#[derive(Deserialize)]
struct PullSide {
    #[serde(default)]
    r#ref: String,
    #[serde(default)]
    sha: String,
}

/// Forgejo caps a page at its instance `max_response_items`, 50 on Codeberg.
const PAGE_SIZE: usize = 50;

#[derive(Deserialize)]
struct ReviewItem {
    id: u64,
    #[serde(default)]
    state: String,
    #[serde(default)]
    comments_count: u64,
    #[serde(default)]
    body: String,
    #[serde(default)]
    user: ForgejoUser,
    #[serde(default)]
    submitted_at: String,
    #[serde(default)]
    dismissed: bool,
}

/// A `REQUEST_REVIEW` row is a pending request.
fn review_standing(author: &str, reviews: &[ReviewItem]) -> Vec<crate::ci::PrReviewer> {
    let events = reviews.iter().filter_map(|review| {
        let verdict = match review.state.as_str() {
            "REQUEST_REVIEW" => None,
            _ => Some(review.verdict()?),
        };
        Some((review.user.login.clone(), verdict))
    });
    reviewers_from(author, events)
}

impl ReviewItem {
    /// A `COMMENT` review with no summary only carries line comments, which
    /// the diff already shows.
    /// Forgejo keeps a dismissed review's state, so we read its `dismissed` flag.
    fn verdict(&self) -> Option<PrVerdict> {
        if self.dismissed {
            return None;
        }
        match self.state.as_str() {
            "APPROVED" => Some(PrVerdict::Approved),
            "REQUEST_CHANGES" => Some(PrVerdict::ChangesRequested),
            "COMMENT" => Some(PrVerdict::Commented),
            _ => None,
        }
    }

    fn into_note(self) -> Option<PrNote> {
        let verdict = match self.verdict()? {
            PrVerdict::Commented if self.body.trim().is_empty() => return None,
            verdict => verdict,
        };
        Some(PrNote {
            id: format!("review-{}", self.id),
            author: self.user.login,
            body: self.body,
            at: epoch_secs(&self.submitted_at),
            verdict: Some(verdict),
            thread_id: None,
            reply_to: None,
        })
    }
}

/// `position` is the new-file line and `original_position` the old-file one,
/// `0` meaning "not this side"; `extra_lines_count` counts lines after the anchor.
#[derive(Deserialize)]
struct ReviewCommentItem {
    id: u64,
    #[serde(default)]
    pull_request_review_id: u64,
    #[serde(default)]
    path: String,
    #[serde(default)]
    position: u32,
    #[serde(default)]
    original_position: u32,
    #[serde(default)]
    extra_lines_count: u32,
    #[serde(default)]
    body: String,
    #[serde(default)]
    user: ForgejoUser,
    /// `null` while the thread is open.
    #[serde(default)]
    resolver: Option<ForgejoUser>,
    #[serde(default)]
    created_at: String,
}

impl ReviewCommentItem {
    fn into_comment(self) -> PrComment {
        let new_side = self.original_position == 0;
        let anchor = if new_side {
            self.position
        } else {
            self.original_position
        };
        PrComment {
            id: self.id.to_string(),
            path: self.path,
            line: (anchor > 0).then_some(anchor + self.extra_lines_count),
            start_line: (self.extra_lines_count > 0).then_some(anchor),
            new_side,
            body: self.body,
            author: self.user.login,
            reply_to: None,
            thread_id: Some(self.pull_request_review_id.to_string()),
            resolved: self.resolver.is_some(),
            at: epoch_secs(&self.created_at),
        }
    }
}

/// Forgejo carries no parent id: a thread is the comments sharing a review, a
/// path and a signed line, rooted at the lowest id. We sort, since the API's
/// order across groups is nondeterministic.
fn into_threads(mut items: Vec<ReviewCommentItem>) -> Vec<PrComment> {
    items.sort_by_key(|item| item.id);
    let mut roots: HashMap<(u64, String, u32, u32, u32), u64> = HashMap::new();
    let mut comments = Vec::with_capacity(items.len());
    for item in items {
        // a reply repeats its parent's span exactly, so a different span is a different thread
        let key = (
            item.pull_request_review_id,
            item.path.clone(),
            item.position,
            item.original_position,
            item.extra_lines_count,
        );
        let id = item.id;
        let root = *roots.entry(key).or_insert(id);
        let mut comment = item.into_comment();
        if root != id {
            comment.reply_to = Some(root.to_string());
        }
        comments.push(comment);
    }
    comments
}

/// Forgejo anchors at a range's first line and counts the lines after it;
/// diffler's `line` is the range's last line.
fn anchored(
    path: &str,
    body: &str,
    line: u32,
    start_line: Option<u32>,
    new_side: bool,
) -> serde_json::Value {
    let first = start_line.unwrap_or(line);
    serde_json::json!({
        "path": path,
        "body": body,
        "new_position": if new_side { first } else { 0 },
        "old_position": if new_side { 0 } else { first },
        "extra_lines_count": line.saturating_sub(first),
    })
}

/// Forgejo has no whole-file review comment, so one fails the review loudly.
fn review_payload(review: &NewPrReview) -> Result<serde_json::Value> {
    let event = match review.verdict {
        // the API spells approval `APPROVED`; an unrecognised event quietly
        // creates a pending, invisible review
        ReviewVerdict::Approve => "APPROVED",
        ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
        ReviewVerdict::Comment => "COMMENT",
    };
    let comments: Vec<serde_json::Value> = review
        .comments
        .iter()
        .map(|c| {
            let line = c
                .line
                .ok_or(CiError::Unsupported("whole-file comments on Forgejo"))?;
            Ok(anchored(&c.path, &c.body, line, c.start_line, c.new_side))
        })
        .collect::<Result<_>>()?;
    Ok(serde_json::json!({
        "event": event,
        "body": review.body,
        "commit_id": review.head_oid,
        "comments": comments,
    }))
}

#[derive(Deserialize)]
struct RunsResponse {
    #[serde(default)]
    workflow_runs: Vec<RunItem>,
}

/// `index_in_repo` is the run number tasks and the web URL use, so it becomes the `RunId`.
#[derive(Deserialize)]
struct RunItem {
    index_in_repo: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    workflow_id: String,
    #[serde(default)]
    prettyref: String,
    #[serde(default)]
    commit_sha: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    created: Option<String>,
}

impl RunItem {
    fn into_run(self) -> CiRun {
        CiRun {
            id: RunId(self.index_in_repo.to_string()),
            name: self.workflow_id,
            title: self.title,
            branch: self.prettyref,
            commit: self.commit_sha,
            author: String::new(),
            created: self.created.as_deref().and_then(parse_ts),
            status: map_status(&self.status, None),
            url: (!self.html_url.is_empty()).then_some(self.html_url),
            remote: None,
        }
    }
}

#[derive(Deserialize)]
struct TasksResponse {
    #[serde(default)]
    workflow_runs: Vec<WorkflowRun>,
}

/// Fields default so a forge that omits one shows a blank and still parses.
#[derive(Deserialize)]
struct WorkflowRun {
    id: u64,
    #[serde(default)]
    run_number: Option<u64>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
}

fn parse_ts(iso: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(iso, &time::format_description::well_known::Rfc3339).ok()
}

fn map_status(status: &str, conclusion: Option<&str>) -> JobStatus {
    crate::ci::map_conclusion(conclusion).unwrap_or(match status {
        "running" | "in_progress" => JobStatus::Running,
        "success" => JobStatus::Ok,
        "failure" => JobStatus::Failed,
        _ => JobStatus::Queued,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ci::exec::test_support::RecordingRunner;

    #[tokio::test]
    async fn list_runs_parses_the_tasks_envelope() {
        let json = r#"{"workflow_runs":[
            {"id":900,"index_in_repo":7,"workflow_id":"ci.yml","title":"fix things",
             "prettyref":"main","commit_sha":"abc1234","status":"success",
             "html_url":"https://codeberg.org/acme/widgets/actions/runs/7",
             "created":"2026-06-26T10:00:00Z"}]}"#;
        let runs = ForgejoProvider::new(
            Box::new(RecordingRunner::new(&[("actions/runs", json)])),
            Some("codeberg.org".into()),
            "acme/widgets".into(),
            None,
            None,
        )
        .list_runs(10)
        .await
        .expect("runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, RunId("7".into()));
        assert_eq!(runs[0].branch, "main");
        assert_eq!(runs[0].commit, "abc1234");
        assert_eq!(runs[0].status, JobStatus::Ok);
        assert!(runs[0].created.is_some());
    }

    #[tokio::test]
    async fn a_failed_call_never_leaks_the_token() {
        struct FailingRunner;
        #[async_trait::async_trait]
        impl crate::ci::exec::CommandRunner for FailingRunner {
            async fn run(&self, program: &'static str, args: &[String]) -> Result<String> {
                Err(CiError::Exec {
                    cmd: format!("{program} {}", args.join(" ")),
                    message: "curl: (22) The requested URL returned error: 401".into(),
                })
            }
        }
        let err = ForgejoProvider::new(
            Box::new(FailingRunner),
            Some("codeberg.org".into()),
            "acme/widgets".into(),
            Some("sekret-token".into()),
            None,
        )
        .list_runs(10)
        .await
        .expect_err("fails");
        let text = err.to_string();
        assert!(!text.contains("sekret-token"), "token redacted: {text}");
        assert!(text.contains("***"));
    }

    #[tokio::test]
    async fn list_runs_scopes_to_the_branch() {
        let json = r#"{"workflow_runs":[
            {"id":900,"index_in_repo":7,"workflow_id":"ci.yml","prettyref":"main","status":"success"},
            {"id":901,"index_in_repo":8,"workflow_id":"ci.yml","prettyref":"feat/x","status":"success"}]}"#;
        let runs = ForgejoProvider::new(
            Box::new(RecordingRunner::new(&[("actions/runs", json)])),
            Some("codeberg.org".into()),
            "acme/widgets".into(),
            None,
            Some("feat/x".into()),
        )
        .list_runs(10)
        .await
        .expect("runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, RunId("8".into()));
    }

    #[tokio::test]
    async fn no_host_fails_closed_without_ever_calling_curl() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[(
            "actions/runs",
            r#"{"workflow_runs":[]}"#,
        )]));
        let err = ForgejoProvider::new(
            Box::new(runner.clone()),
            None,
            "acme/widgets".into(),
            Some("sekret-token".into()),
            None,
        )
        .list_runs(10)
        .await
        .expect_err("no host to target");
        assert!(matches!(err, CiError::NotFound(_)));
        assert!(
            runner.calls().is_empty(),
            "an unresolved host must never reach curl, e.g. a hardcoded default"
        );
    }

    #[tokio::test]
    async fn current_pr_propagates_a_parse_failure_like_list_prs() {
        let err = ForgejoProvider::new(
            Box::new(RecordingRunner::new(&[("pulls", "not json")])),
            Some("codeberg.org".into()),
            "acme/widgets".into(),
            None,
            Some("feat/x".into()),
        )
        .current_pr()
        .await
        .expect_err("malformed body must not silently read as \"no PR\"");
        assert!(matches!(err, CiError::Parse { .. }));
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    use crate::ci::exec::test_support::RecordingRunner;
    use std::sync::Arc;

    const REVIEWS: &str = r#"[
        {"id":500,"state":"COMMENT","comments_count":4},
        {"id":501,"state":"REQUEST_REVIEW","comments_count":0}]"#;

    /// Out of id order on purpose, since the API's group order is nondeterministic.
    const COMMENTS: &str = r#"[
        {"id":31,"pull_request_review_id":500,"path":"src.rs","position":5,
         "original_position":0,"extra_lines_count":1,"body":"the range",
         "user":{"login":"reviewer"},"resolver":null,"created_at":"2026-08-01T18:23:45Z"},
        {"id":12,"pull_request_review_id":500,"path":"src.rs","position":2,
         "original_position":0,"extra_lines_count":0,"body":"the root",
         "user":{"login":"reviewer"},"resolver":{"login":"reviewer"},
         "created_at":"2026-08-01T18:23:45Z"},
        {"id":40,"pull_request_review_id":500,"path":"src.rs","position":0,
         "original_position":2,"extra_lines_count":0,"body":"the old side",
         "user":{"login":"reviewer"},"created_at":"2026-08-01T18:23:45Z"},
        {"id":20,"pull_request_review_id":500,"path":"src.rs","position":2,
         "original_position":0,"extra_lines_count":0,"body":"the reply",
         "user":{"login":"agent"},"created_at":"2026-08-01T18:24:00Z"}]"#;

    fn provider(runner: &Arc<RecordingRunner>) -> ForgejoProvider {
        ForgejoProvider::new(
            Box::new(Arc::clone(runner)),
            Some("codeberg.org".to_owned()),
            "acme/widgets".to_owned(),
            None,
            None,
        )
    }

    fn listing_runner() -> Arc<RecordingRunner> {
        Arc::new(RecordingRunner::new(&[
            ("reviews/500/comments", COMMENTS),
            ("reviews?limit", REVIEWS),
        ]))
    }

    fn comment(number: u64, line: u32, start_line: Option<u32>, new_side: bool) -> NewPrComment {
        NewPrComment {
            number,
            head_oid: "abc".to_owned(),
            path: "src.rs".to_owned(),
            line: Some(line),
            start_line,
            new_side,
            counterpart: None,
            body: "a note".to_owned(),
        }
    }

    #[tokio::test]
    async fn a_comment_anchor_survives_the_round_trip() {
        let comments = provider(&listing_runner())
            .pr_comments(7)
            .await
            .expect("comments");
        let by_id = |id: &str| {
            comments
                .iter()
                .find(|c| c.id == id)
                .cloned()
                .expect("comment")
        };

        let single = by_id("12");
        assert_eq!((single.line, single.start_line), (Some(2), None));
        assert!(single.new_side);
        assert!(single.resolved, "a resolver marks the thread resolved");

        // `extra_lines_count` counts after the anchor, so 5 + 1 ends at 6
        let range = by_id("31");
        assert_eq!((range.line, range.start_line), (Some(6), Some(5)));
        assert!(range.new_side);

        let old = by_id("40");
        assert_eq!((old.line, old.start_line), (Some(2), None));
        assert!(!old.new_side, "old_position wins when it is set");
    }

    #[tokio::test]
    async fn a_thread_roots_at_its_lowest_id_and_carries_the_review() {
        let comments = provider(&listing_runner())
            .pr_comments(7)
            .await
            .expect("comments");
        let threaded: Vec<(&str, Option<&str>)> = comments
            .iter()
            .map(|c| (c.id.as_str(), c.reply_to.as_deref()))
            .collect();
        assert_eq!(
            threaded,
            [("12", None), ("20", Some("12")), ("31", None), ("40", None)],
            "same review, path and line: the later id replies to the earlier"
        );
        assert!(
            comments
                .iter()
                .all(|c| c.thread_id.as_deref() == Some("500")),
            "a reply needs the review id"
        );
    }

    #[tokio::test]
    async fn a_review_request_row_is_not_fetched_as_a_review() {
        let runner = listing_runner();
        let _ = provider(&runner).pr_comments(7).await;
        assert!(
            !runner
                .calls()
                .iter()
                .any(|call| call.contains("reviews/501/comments")),
            "a REQUEST_REVIEW row has no comments to fetch"
        );
    }

    #[tokio::test]
    async fn submitting_spells_approval_the_way_the_api_does() {
        let runner = Arc::new(RecordingRunner::new(&[("reviews", "{}")]));
        let _ = provider(&runner)
            .submit_pr_review(&NewPrReview {
                number: 7,
                head_oid: "abc".to_owned(),
                verdict: ReviewVerdict::Approve,
                body: "looks good".to_owned(),
                comments: vec![comment(7, 6, Some(5), true), comment(7, 2, None, false)],
            })
            .await;
        let call = runner.calls().remove(0);
        assert!(call.contains(r#""event":"APPROVED""#), "{call}");
        assert!(call.contains(r#""commit_id":"abc""#), "{call}");
        assert!(
            call.contains(r#""extra_lines_count":1,"new_position":5,"old_position":0"#),
            "{call}"
        );
        assert!(
            call.contains(r#""extra_lines_count":0,"new_position":0,"old_position":2"#),
            "{call}"
        );
    }

    #[tokio::test]
    async fn a_whole_file_comment_is_rejected_not_silently_dropped() {
        let runner = Arc::new(RecordingRunner::new(&[("reviews", "{}")]));
        let whole_file = NewPrComment {
            line: None,
            ..comment(7, 0, None, true)
        };
        let err = provider(&runner)
            .post_pr_comment(&whole_file)
            .await
            .expect_err("Forgejo has no file-level comment");
        assert!(matches!(err, CiError::Unsupported(_)), "{err:?}");
        assert!(runner.calls().is_empty(), "never reaches the network");

        let err = provider(&runner)
            .submit_pr_review(&NewPrReview {
                number: 7,
                head_oid: "abc".to_owned(),
                verdict: ReviewVerdict::Comment,
                body: String::new(),
                comments: vec![whole_file],
            })
            .await
            .expect_err("a batch carrying one fails the whole review");
        assert!(matches!(err, CiError::Unsupported(_)), "{err:?}");
        assert!(runner.calls().is_empty(), "never reaches the network");
    }

    #[tokio::test]
    async fn a_reply_repeats_the_parents_anchor_on_the_parents_review() {
        let runner = Arc::new(RecordingRunner::new(&[
            ("reviews/500/comments", COMMENTS),
            ("reviews?limit", REVIEWS),
        ]));
        let _ = provider(&runner).reply_pr_comment(7, "31", "a reply").await;
        let posted = runner
            .calls()
            .into_iter()
            .find(|call| call.contains("-X POST"))
            .expect("a reply was posted");
        assert!(posted.contains("pulls/7/reviews/500/comments"), "{posted}");
        assert!(
            posted.contains(r#""extra_lines_count":1,"new_position":5,"old_position":0"#),
            "{posted}"
        );
    }

    #[tokio::test]
    async fn deleting_uses_the_review_scoped_route() {
        let runner = listing_runner();
        let _ = provider(&runner).delete_pr_comment(7, "31").await;
        let deleted = runner
            .calls()
            .into_iter()
            .find(|call| call.contains("-X DELETE"))
            .expect("a delete was sent");
        assert!(
            deleted.contains("pulls/7/reviews/500/comments/31"),
            "{deleted}"
        );
    }

    #[tokio::test]
    async fn editing_patches_the_issue_comment() {
        let runner = Arc::new(RecordingRunner::new(&[("issues/comments", "{}")]));
        let _ = provider(&runner)
            .update_pr_comment(7, "31", "new text")
            .await;
        let call = runner.calls().remove(0);
        assert!(call.contains("-X PATCH"), "{call}");
        assert!(call.contains("issues/comments/31"), "{call}");
        assert!(call.contains(r#"{"body":"new text"}"#), "{call}");
    }

    #[tokio::test]
    async fn a_failed_write_never_leaks_the_token() {
        struct FailingRunner;
        #[async_trait::async_trait]
        impl crate::ci::exec::CommandRunner for FailingRunner {
            async fn run(&self, program: &'static str, args: &[String]) -> Result<String> {
                Err(CiError::Exec {
                    cmd: format!("{program} {}", args.join(" ")),
                    // a forge can echo the request back, token and all
                    message: format!(
                        "curl: (22) error 422: {{\"message\":\"rejected {}\"}}",
                        args.join(" ")
                    ),
                })
            }
        }
        let err = ForgejoProvider::new(
            Box::new(FailingRunner),
            Some("codeberg.org".into()),
            "acme/widgets".into(),
            Some("sekret-token".into()),
            None,
        )
        .submit_pr_review(&NewPrReview {
            number: 7,
            head_oid: "abc".to_owned(),
            verdict: ReviewVerdict::Comment,
            body: String::new(),
            comments: vec![comment(7, 2, None, true)],
        })
        .await
        .expect_err("fails");
        let text = err.to_string();
        assert!(!text.contains("sekret-token"), "token redacted: {text}");
        assert!(text.contains("rejected"), "the forge's reason survives");
        assert!(
            text.contains("***"),
            "the redaction reached the body: {text}"
        );
    }
}

#[cfg(test)]
mod create_pr_tests {
    use super::*;
    use crate::ci::exec::test_support::RecordingRunner;
    use crate::ci::provider::NewPullRequest;
    use std::sync::Arc;

    fn request(draft: bool) -> NewPullRequest {
        NewPullRequest {
            base: "main".to_owned(),
            head: "feat/x".to_owned(),
            title: "a title".to_owned(),
            body: "a body".to_owned(),
            draft,
        }
    }

    fn provider(runner: &Arc<RecordingRunner>) -> ForgejoProvider {
        ForgejoProvider::new(
            Box::new(Arc::clone(runner)),
            Some("codeberg.org".to_owned()),
            "acme/widgets".to_owned(),
            None,
            None,
        )
    }

    const CREATED: &str = r#"{"number":7,"title":"a title","html_url":"https://codeberg.org/acme/widgets/pulls/7",
        "head":{"ref":"feat/x","sha":"abc"},"base":{"ref":"main","sha":"def"},"user":{"login":"reviewer"}}"#;

    #[tokio::test]
    async fn create_posts_json_and_reads_the_pull_back() {
        let runner = Arc::new(RecordingRunner::new(&[("pulls", CREATED)]));
        let pr = provider(&runner)
            .create_pr(&request(false))
            .await
            .expect("created");
        assert_eq!((pr.number, pr.head_ref.as_str()), (7, "feat/x"));
        let call = runner.calls().remove(0);
        assert!(call.contains("-X POST"), "{call}");
        assert!(call.contains(r#""title":"a title""#), "{call}");
    }

    #[tokio::test]
    async fn a_conversation_merges_issue_comments_and_review_summaries() {
        let pull = r#"{"number":7,"title":"a title","head":{"ref":"feat/x","sha":"abc"},
            "base":{"ref":"main","sha":"def"},"user":{"login":"author"},"body":"the body",
            "state":"closed","merged":true,"labels":[{"name":"bug"}],"changed_files":1}"#;
        let comments = r#"[{"id":5,"body":"a remark","user":{"login":"reviewer"},
            "created_at":"2026-08-02T00:00:00Z"}]"#;
        let reviews = r#"[
            {"id":7,"state":"REQUEST_REVIEW","body":"","user":{"login":"lead"}},
            {"id":5,"state":"APPROVED","body":"","user":{"login":"lead"},"submitted_at":"2026-08-03T00:00:00Z"},
            {"id":6,"state":"COMMENT","body":"","comments_count":2,"user":{"login":"lead"}},
            {"id":8,"state":"REQUEST_CHANGES","body":"","dismissed":true,"user":{"login":"critic"}}]"#;
        let runner = Arc::new(RecordingRunner::new(&[
            ("pulls/7/reviews", reviews),
            ("issues/7/comments", comments),
            ("pulls/7", pull),
        ]));
        let conversation = provider(&runner).pr_conversation(7).await.expect("read");
        assert_eq!(conversation.state, PrState::Merged);
        assert_eq!(conversation.labels, [Label::new("bug".to_owned(), "")]);
        let ids: Vec<&str> = conversation.notes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            ids,
            ["5", "review-5"],
            "review ids never collide with comment ids"
        );
        let standing: Vec<(&str, Option<PrVerdict>)> = conversation
            .reviewers
            .iter()
            .map(|r| (r.login.as_str(), r.verdict))
            .collect();
        assert_eq!(
            standing,
            [("lead", None)],
            "a request after the approval asks for a new review; a dismissed one counts for nothing"
        );
    }

    #[tokio::test]
    async fn the_listing_summarizes_draft_size_labels_and_comments() {
        let listing = r#"[{"number":7,"title":"WIP: Guard","head":{"ref":"feat","sha":"aa1"},
            "base":{"ref":"main","sha":"bb2"},"user":{"login":"author"},
            "labels":[{"name":"bug","color":"d73a4a"}],"additions":12,"deletions":3,"comments":2,
            "updated_at":"2026-08-07T10:00:00Z"}]"#;
        let runner = Arc::new(RecordingRunner::new(&[("pulls?state=open", listing)]));
        let listed = provider(&runner)
            .list_prs(&PrFilter::default())
            .await
            .expect("listing");
        let summary = &listed[0].summary;
        assert!(summary.draft, "a WIP: title marks a draft");
        assert_eq!((summary.additions, summary.deletions), (Some(12), Some(3)));
        assert_eq!(summary.comments, Some(2));
        assert_eq!(summary.labels, [Label::new("bug".to_owned(), "d73a4a")]);
        assert_eq!(summary.updated, 1_786_096_800);
    }

    #[tokio::test]
    async fn a_filter_keeps_the_pulls_asking_me_that_match_every_toggle() {
        let pulls = r#"[
            {"number":1,"title":"Asks me","head":{"ref":"a","sha":"1"},"base":{"ref":"main","sha":"0"},
             "user":{"login":"peer"},"labels":[{"name":"backend"}],"requested_reviewers":[{"login":"reviewer"}]},
            {"number":2,"title":"WIP: Asks me, draft","head":{"ref":"b","sha":"2"},"base":{"ref":"main","sha":"0"},
             "user":{"login":"peer"},"labels":[{"name":"backend"}],"requested_reviewers":[{"login":"reviewer"}]},
            {"number":3,"title":"Asks someone else","head":{"ref":"c","sha":"3"},"base":{"ref":"main","sha":"0"},
             "user":{"login":"peer"},"labels":[{"name":"backend"}],"requested_reviewers":null},
            {"number":4,"title":"Other label","head":{"ref":"d","sha":"4"},"base":{"ref":"main","sha":"0"},
             "user":{"login":"peer"},"labels":[],"requested_reviewers":[{"login":"reviewer"}]}]"#;
        let runner = Arc::new(RecordingRunner::new(&[
            ("api/v1/user", r#"{"login":"reviewer"}"#),
            ("pulls?state=open", pulls),
        ]));
        let filter = PrFilter {
            preset: PrPreset::Review,
            drafts: crate::narrow::Narrow::Hide,
            label: Some("backend".to_owned()),
            ..PrFilter::default()
        };
        let listed = provider(&runner).list_prs(&filter).await.expect("listing");
        let numbers: Vec<u64> = listed.iter().map(|listed| listed.pr.number).collect();
        assert_eq!(numbers, [1]);
        let only_drafts = PrFilter {
            drafts: crate::narrow::Narrow::Only,
            ..filter
        };
        let listed = provider(&runner)
            .list_prs(&only_drafts)
            .await
            .expect("listing");
        let numbers: Vec<u64> = listed.iter().map(|listed| listed.pr.number).collect();
        assert_eq!(numbers, [2]);
    }

    #[tokio::test]
    async fn candidates_list_who_can_review_and_a_request_posts_the_login() {
        let users = r#"[{"login":"author"},{"login":"peer"}]"#;
        let runner = Arc::new(RecordingRunner::new(&[
            ("requested_reviewers", ""),
            ("/reviewers", users),
        ]));
        let candidates = provider(&runner)
            .reviewer_candidates(7)
            .await
            .expect("list");
        let logins: Vec<&str> = candidates.iter().map(|c| c.login.as_str()).collect();
        assert_eq!(logins, ["author", "peer"]);
        provider(&runner)
            .request_reviewer(7, "peer")
            .await
            .expect("requested");
        let call = runner.calls().pop().unwrap_or_default();
        assert!(
            call.contains("repos/acme/widgets/pulls/7/requested_reviewers")
                && call.contains(r#"{"reviewers":["peer"]}"#),
            "{call}"
        );
    }

    #[tokio::test]
    async fn a_note_posts_to_the_pull_as_an_issue_comment() {
        let runner = Arc::new(RecordingRunner::new(&[]));
        provider(&runner)
            .post_pr_note(&NewPrNote {
                number: 7,
                body: "looks good".to_owned(),
                reply_to: None,
            })
            .await
            .expect("posted");
        let call = runner.calls().remove(0);
        assert!(
            call.contains("repos/acme/widgets/issues/7/comments"),
            "{call}"
        );
        assert!(call.contains(r#"{"body":"looks good"}"#), "{call}");
    }

    #[tokio::test]
    async fn a_draft_becomes_a_wip_title() {
        let runner = Arc::new(RecordingRunner::new(&[("pulls", CREATED)]));
        let _ = provider(&runner).create_pr(&request(true)).await;
        let call = runner.calls().remove(0);
        assert!(call.contains(r#""title":"WIP: a title""#), "{call}");
    }
}
