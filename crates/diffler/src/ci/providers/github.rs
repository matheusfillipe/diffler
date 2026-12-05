//! GitHub Actions through `gh`. We read the job DAG from the run's workflow
//! YAML `jobs.<id>.needs`, since the run API omits it, and inline a `uses:`
//! job's reusable workflow so its jobs show with real edges.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::ci::error::{CiError, Result, parse_json};
use crate::ci::exec::CommandRunner;
use crate::ci::filter::PrFilter;
use crate::ci::model::{
    Annotation, AnnotationLevel, Artifact, CiJob, CiJobLeg, CiRun, JobId, JobStatus, Label,
    ListedPr, LogChunk, LogStepMeta, PrComment, PrConversation, PrNote, PrState, PrSummary,
    PrVerdict, PullRequest, ReviewerCandidate, RunDetail, RunExtras, RunId, reviewers_from,
    ts_sort_key,
};
use crate::ci::provider::{ForgeProvider, NewPrNote, ProviderKind};

pub type YamlCache = std::sync::Arc<std::sync::Mutex<HashMap<String, String>>>;

const ALLOW_ESCAPES: &str = "--allow-escape-sequences";

/// The bot that writes Copilot's code reviews.
const COPILOT_REVIEWER: &str = "copilot-pull-request-reviewer";

/// We keep the last response per endpoint so the next poll asks conditionally;
/// a `304` costs no rate limit, which keeps the runs list live.
#[derive(Debug, Clone)]
pub struct Conditional {
    pub etag: String,
    pub body: String,
}

pub type EtagCache = std::sync::Arc<std::sync::Mutex<HashMap<String, Conditional>>>;

pub struct GitHubProvider {
    runner: Box<dyn CommandRunner>,
    etags: EtagCache,
    /// Reusable-workflow bodies keyed by contents path, which embeds the ref,
    /// so entries never go stale.
    yaml_cache: YamlCache,
    /// Every `.github/workflows/*.yml` body; a run matches its own by `name:`.
    workflows: Vec<String>,
    /// `None` on detached HEAD.
    branch: Option<String>,
    /// `owner/name` of the picked remote. `gh` resolves a fork to its parent
    /// unless told otherwise, so every call names the repo.
    slug: Option<String>,
}

impl GitHubProvider {
    pub fn new(
        runner: Box<dyn CommandRunner>,
        workflows: Vec<String>,
        branch: Option<String>,
        yaml_cache: YamlCache,
        etags: EtagCache,
        slug: Option<String>,
    ) -> Self {
        Self {
            runner,
            etags,
            yaml_cache,
            workflows,
            branch,
            slug,
        }
    }

    /// Leaves the placeholders to `gh` when the remote named no parsable repo.
    fn scoped(&self, path: &str) -> String {
        let Some((owner, name)) = self.slug.as_deref().and_then(|s| s.split_once('/')) else {
            return path.to_owned();
        };
        path.replace("{owner}", owner).replace("{repo}", name)
    }

    /// Subcommands take `-R`; `gh api` paths go through [`Self::scoped`].
    async fn gh(&self, args: &[String]) -> Result<String> {
        let mut args = args.to_vec();
        if let Some(slug) = self.slug.clone() {
            args.push("-R".to_owned());
            args.push(slug);
        }
        self.runner.run("gh", &args).await
    }

    /// `gh` exits non-zero on a `304`, so we read the status from the response.
    async fn conditional_api(&self, path: &str) -> Result<String> {
        let known = self
            .etags
            .lock()
            .ok()
            .and_then(|cache| cache.get(path).cloned());
        let mut args = vec!["api".to_owned(), "-i".to_owned(), self.scoped(path)];
        if let Some(cached) = &known {
            args.push("-H".to_owned());
            args.push(format!("If-None-Match: {}", cached.etag));
        }
        let raw = self.runner.run_ignoring_status("gh", &args).await?;
        let (status, headers, body) = split_response(&raw);
        match status {
            Some(304) => known
                .map(|cached| cached.body)
                .ok_or_else(|| CiError::Parse {
                    what: "gh api".to_owned(),
                    message: "304 without a cached body".to_owned(),
                }),
            Some(200) => {
                if let (Some(etag), Ok(mut cache)) = (header(&headers, "etag"), self.etags.lock()) {
                    cache.insert(
                        path.to_owned(),
                        Conditional {
                            etag,
                            body: body.clone(),
                        },
                    );
                }
                Ok(body)
            }
            _ => Err(CiError::Exec {
                cmd: format!("gh api {path}"),
                message: raw.lines().next().unwrap_or("no response").to_owned(),
            }),
        }
    }

    /// `gh api <path>`; `{owner}`/`{repo}` in `path` resolve to the current repo.
    async fn api(&self, path: &str) -> Result<String> {
        self.runner
            .run("gh", &["api".to_owned(), self.scoped(path)])
            .await
    }

    /// Newer `gh` refuses to print a response holding terminal escapes, which
    /// every coloured CI log does, and older `gh` rejects the flag that allows
    /// them, so we only pass it once `gh` asks for it.
    async fn api_log(&self, path: &str) -> Result<String> {
        match self.api(path).await {
            Err(CiError::Exec { message, .. }) if message.contains(ALLOW_ESCAPES) => {
                self.runner
                    .run(
                        "gh",
                        &[
                            "api".to_owned(),
                            ALLOW_ESCAPES.to_owned(),
                            self.scoped(path),
                        ],
                    )
                    .await
            }
            other => other,
        }
    }

    /// Thread handle and resolution per review-comment database id, from the
    /// GraphQL `reviewThreads` connection (REST exposes neither).
    async fn review_threads(&self, number: u64) -> Result<HashMap<u64, (String, bool)>> {
        let (owner, name) = self.repo_slug().await?;
        let query = "query($owner:String!,$name:String!,$number:Int!,$cursor:String){\
            repository(owner:$owner,name:$name){pullRequest(number:$number){\
            reviewThreads(first:100,after:$cursor){pageInfo{hasNextPage endCursor}\
            nodes{id isResolved comments(first:100){nodes{databaseId}}}}}}}";
        let mut map = HashMap::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut args = vec![
                "api".to_owned(),
                "graphql".to_owned(),
                "-f".to_owned(),
                format!("query={query}"),
                "-f".to_owned(),
                format!("owner={owner}"),
                "-f".to_owned(),
                format!("name={name}"),
                "-F".to_owned(),
                format!("number={number}"),
            ];
            if let Some(cursor) = &cursor {
                args.push("-f".to_owned());
                args.push(format!("cursor={cursor}"));
            }
            let raw = self.runner.run("gh", &args).await?;
            let page: ThreadsPage = parse_json("review threads", &raw)?;
            let threads = page.data.repository.pull_request.review_threads;
            for node in threads.nodes {
                for comment in node.comments.nodes {
                    map.insert(comment.database_id, (node.id.clone(), node.is_resolved));
                }
            }
            // a next page without a cursor would refetch page one forever
            if !threads.page_info.has_next_page || threads.page_info.end_cursor.is_none() {
                return Ok(map);
            }
            cursor = threads.page_info.end_cursor;
        }
    }

    async fn search_prs(&self, search: &str) -> Result<Vec<ListedPr>> {
        let query = format!(
            "query($q:String!){{search(type:ISSUE,query:$q,first:50){{nodes{{\
            ... on PullRequest{{{PR_LISTING_FIELDS}}}}}}}}}"
        );
        let args = [
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={query}"),
            "-f".to_owned(),
            format!("q={search}"),
        ];
        let raw = self.runner.run("gh", &args).await?;
        let page: PrSearchPage = parse_json("pr search", &raw)?;
        Ok(page
            .data
            .search
            .nodes
            .into_iter()
            .map(PrListingApi::into_listed)
            .collect())
    }

    /// For GraphQL calls, where `gh` expands no `{owner}`/`{repo}` placeholders.
    async fn repo_slug(&self) -> Result<(String, String)> {
        if let Some((owner, name)) = self.slug.as_deref().and_then(|s| s.split_once('/')) {
            return Ok((owner.to_owned(), name.to_owned()));
        }
        let raw = self
            .runner
            .run(
                "gh",
                &[
                    "repo".to_owned(),
                    "view".to_owned(),
                    "--json".to_owned(),
                    "owner,name".to_owned(),
                ],
            )
            .await?;
        let slug: RepoSlug = parse_json("repo slug", &raw)?;
        Ok((slug.owner.login, slug.name))
    }

    /// The pull request's node id and its pending review requests. We ask
    /// GraphQL, since `gh pr view` leaves out a request to a bot like Copilot.
    async fn pr_handle(&self, number: u64) -> Result<PrHandleApi> {
        let (owner, name) = self.repo_slug().await?;
        let query = "query($owner:String!,$name:String!,$number:Int!){\
            repository(owner:$owner,name:$name){pullRequest(number:$number){id \
            reviewRequests(first:50){nodes{requestedReviewer{\
            ... on User{login} ... on Bot{login} ... on Team{slug}}}} \
            comments(last:100){nodes{author{__typename login}}} \
            reviews(last:100){nodes{author{__typename login}}}}}}";
        let args = [
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={query}"),
            "-f".to_owned(),
            format!("owner={owner}"),
            "-f".to_owned(),
            format!("name={name}"),
            "-F".to_owned(),
            format!("number={number}"),
        ];
        let raw = self.runner.run("gh", &args).await?;
        let page: PrHandlePage = parse_json("pull request handle", &raw)?;
        Ok(page.data.repository.pull_request)
    }

    /// Copilot reviews as a bot, which only GraphQL's `requestReviews` accepts.
    async fn request_copilot_review(&self, number: u64) -> Result<()> {
        let pull_request = self.pr_handle(number).await?.id;
        let raw = self
            .api(&format!("users/{COPILOT_REVIEWER}%5Bbot%5D"))
            .await?;
        let bot: NodeIdApi = parse_json("copilot reviewer", &raw)?;
        let mutation = "mutation($pr:ID!,$bot:ID!){requestReviews(input:\
            {pullRequestId:$pr,botIds:[$bot],union:true}){clientMutationId}}";
        let args = [
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={mutation}"),
            "-f".to_owned(),
            format!("pr={pull_request}"),
            "-f".to_owned(),
            format!("bot={}", bot.node_id),
        ];
        self.runner.run("gh", &args).await.map(|_| ())
    }

    /// The raw file body, unwrapped from the base64 contents envelope.
    async fn api_raw(&self, path: &str) -> Result<String> {
        self.runner
            .run(
                "gh",
                &[
                    "api".to_owned(),
                    "-H".to_owned(),
                    "Accept: application/vnd.github.raw".to_owned(),
                    self.scoped(path),
                ],
            )
            .await
    }

    async fn fetch_reusable(&self, uses: &str, head_sha: &str) -> Result<Vec<JobSpec>> {
        let path = reusable_contents_path(uses, head_sha).ok_or_else(|| CiError::Parse {
            what: "reusable uses".into(),
            message: uses.to_owned(),
        })?;
        let cached = self
            .yaml_cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(&path).cloned());
        let body = if let Some(body) = cached {
            body
        } else {
            let body = self.api_raw(&path).await?;
            if let Ok(mut cache) = self.yaml_cache.lock() {
                cache.insert(path, body.clone());
            }
            body
        };
        parse_workflow(&body)
    }

    /// Inline each reusable `uses:` job's fetched children with edges rewired
    /// across the boundary; one that can't be fetched stays a single node.
    async fn expand_jobs(
        &self,
        specs: &[JobSpec],
        run_jobs: &[RunJob],
        head_sha: &str,
    ) -> Vec<CiJob> {
        let now = time::OffsetDateTime::now_utc();
        // we scope child ids by the caller's label, the prefix GitHub gives
        // their run-job names, so status and log lookups match them
        let mut children: HashMap<&str, (&str, Vec<JobSpec>)> = HashMap::new();
        for spec in specs {
            if let Some(uses) = &spec.uses
                && let Ok(fetched) = self.fetch_reusable(uses, head_sha).await
                && !fetched.is_empty()
            {
                children.insert(spec.id.as_str(), (spec.label.as_str(), fetched));
            }
        }

        let mut jobs = Vec::new();
        for spec in specs {
            if let Some((_, kids)) = children.get(spec.id.as_str()) {
                for kid in kids {
                    let id = scope(&spec.label, &kid.id);
                    let status_label = scope(&spec.label, &kid.label);
                    let needs = if kid.needs.is_empty() {
                        spec.needs
                            .iter()
                            .flat_map(|d| resolve_dep(d, &children))
                            .map(JobId)
                            .collect()
                    } else {
                        kid.needs
                            .iter()
                            .map(|n| JobId(scope(&spec.label, n)))
                            .collect()
                    };
                    let name = child_display(&id, &status_label, run_jobs);
                    let matches = matching_run_jobs(&id, &status_label, run_jobs);
                    jobs.push(build_job(id, name, needs, &matches, now));
                }
            } else {
                let needs = spec
                    .needs
                    .iter()
                    .flat_map(|d| resolve_dep(d, &children))
                    .map(JobId)
                    .collect();
                let matches = matching_run_jobs(&spec.id, &spec.label, run_jobs);
                jobs.push(build_job(
                    spec.id.clone(),
                    spec.label.clone(),
                    needs,
                    &matches,
                    now,
                ));
            }
        }
        jobs
    }

    /// A node's id plus the `name:` any workflow gives that id. Two workflows
    /// can share an id; a label from the wrong one matches nothing.
    fn labels_of(&self, id: &str) -> Vec<String> {
        let mut labels = vec![id.to_owned()];
        labels.extend(
            self.workflows
                .iter()
                .filter_map(|yaml| parse_workflow(yaml).ok())
                .flatten()
                .filter(|spec| spec.id == id && spec.label != id)
                .map(|spec| spec.label),
        );
        labels
    }

    async fn artifacts(&self, run: &RunId) -> Result<Vec<Artifact>> {
        let raw = self
            .api(&format!(
                "repos/{{owner}}/{{repo}}/actions/runs/{}/artifacts",
                run.0
            ))
            .await?;
        let list: ArtifactList = parse_json("gh api artifacts", &raw)?;
        Ok(list.artifacts.into_iter().map(ArtifactItem::into).collect())
    }

    async fn annotations(&self, run: &RunId) -> Result<Vec<Annotation>> {
        let raw = self
            .api(&format!(
                "repos/{{owner}}/{{repo}}/actions/runs/{}/jobs",
                run.0
            ))
            .await?;
        let jobs: JobsApi = parse_json("gh api jobs", &raw)?;
        let mut annotations = Vec::new();
        for job in jobs.jobs {
            // a GC'd check run 404s; we skip it to keep the other jobs' annotations
            let Ok(raw) = self
                .api(&format!("{}/annotations", job.check_run_url))
                .await
            else {
                continue;
            };
            let Ok(items) = serde_json::from_str::<Vec<AnnotationItem>>(&raw) else {
                continue;
            };
            annotations.extend(items.into_iter().map(AnnotationItem::into));
        }
        Ok(annotations)
    }
}

#[async_trait]
impl ForgeProvider for GitHubProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GitHub
    }

    async fn list_runs(&self, limit: usize) -> Result<Vec<CiRun>> {
        let branch = self
            .branch
            .as_ref()
            .map(|branch| format!("&branch={branch}"))
            .unwrap_or_default();
        let path = format!("repos/{{owner}}/{{repo}}/actions/runs?per_page={limit}{branch}");
        let out = self.conditional_api(&path).await?;
        let raw: RunsApi = parse_json("gh api actions/runs", &out)?;
        Ok(raw
            .workflow_runs
            .into_iter()
            .map(RunApi::into_run)
            .collect())
    }

    async fn run_detail(&self, run: &RunId) -> Result<RunDetail> {
        let args = [
            "run",
            "view",
            &run.0,
            "--json",
            "jobs,displayTitle,headBranch,headSha,status,conclusion,workflowName,createdAt,url",
        ]
        .map(str::to_owned);
        let out = self.gh(&args).await?;
        let view: RunView = parse_json("gh run view", &out)?;

        let specs = self
            .workflows
            .iter()
            .find(|yaml| workflow_name(yaml).as_deref() == Some(view.workflow_name.as_str()))
            .and_then(|yaml| parse_workflow(yaml).ok())
            .unwrap_or_default();
        let jobs = if specs.is_empty() {
            // with no job ids to fold legs under, each run job is its own node
            let now = time::OffsetDateTime::now_utc();
            view.jobs
                .iter()
                .map(|j| CiJob {
                    id: JobId(j.name.clone()),
                    name: j.name.clone(),
                    status: map_status(&j.status, j.conclusion.as_deref()),
                    duration_secs: j.duration_secs(now),
                    needs: Vec::new(),
                    legs: Vec::new(),
                })
                .collect()
        } else {
            self.expand_jobs(&specs, &view.jobs, &view.head_sha).await
        };
        Ok(RunDetail {
            run: view.into_run(run.clone()),
            jobs,
        })
    }

    async fn job_log(&self, run: &RunId, job: &JobId, offset: u64) -> Result<LogChunk> {
        let out = self
            .api(&format!(
                "repos/{{owner}}/{{repo}}/actions/runs/{}/jobs",
                run.0
            ))
            .await?;
        let view: JobList = parse_json("gh api jobs", &out)?;
        // nodes key on the YAML id and the API names jobs by `name:`, so we match either
        let labels = self.labels_of(&job.0);
        let job = view
            .jobs
            .iter()
            .find(|j| {
                labels
                    .iter()
                    .any(|label| j.name == *label || job_matches(&j.name, &job.0, label))
            })
            .ok_or_else(|| CiError::NotFound(format!("job {} in run {}", job.0, run.0)))?;
        let steps = job.steps.iter().map(RunStep::to_meta).collect();
        let done = job_finished(&job.status, job.conclusion.as_deref());

        // the log archive 404s until the job finishes, so a running job gets
        // its live step states and no text
        let log_path = format!(
            "repos/{{owner}}/{{repo}}/actions/jobs/{}/logs",
            job.database_id
        );
        match self.api_log(&log_path).await {
            Ok(full) => {
                // we honour `offset` so a re-poll racing `done` duplicates nothing
                let mut start = usize::try_from(offset)
                    .unwrap_or(usize::MAX)
                    .min(full.len());
                while start > 0 && !full.is_char_boundary(start) {
                    start -= 1;
                }
                let next_offset = full.len() as u64;
                Ok(LogChunk {
                    text: full.get(start..).unwrap_or_default().to_owned(),
                    steps,
                    next_offset,
                    done,
                })
            }
            Err(_) if !done => Ok(LogChunk {
                text: String::new(),
                steps,
                next_offset: offset,
                done: false,
            }),
            Err(err) => Err(err),
        }
    }

    async fn run_extras(&self, run: &RunId) -> Result<RunExtras> {
        // a failed section shows empty so the graph page still opens; the host
        // re-polls extras only while they are absent
        Ok(RunExtras {
            artifacts: self.artifacts(run).await.unwrap_or_default(),
            annotations: self.annotations(run).await.unwrap_or_default(),
        })
    }

    /// `gh pr list` fetches every check run and comment body and takes seconds
    /// on a busy repo, so we query only the rollup state and the comment count.
    async fn list_prs(&self, filter: &PrFilter) -> Result<Vec<ListedPr>> {
        let (owner, name) = self.repo_slug().await?;
        if !filter.is_all() {
            return self
                .search_prs(&filter.github_search(&format!("{owner}/{name}")))
                .await;
        }
        let query = format!(
            "query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{\
            pullRequests(states:OPEN,first:50,orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{{\
            {PR_LISTING_FIELDS}}}}}}}}}"
        );
        let args = [
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={query}"),
            "-f".to_owned(),
            format!("owner={owner}"),
            "-f".to_owned(),
            format!("name={name}"),
        ];
        let raw = self.runner.run("gh", &args).await?;
        let page: PrListPage = parse_json("pr list", &raw)?;
        Ok(page
            .data
            .repository
            .pull_requests
            .nodes
            .into_iter()
            .map(PrListingApi::into_listed)
            .collect())
    }

    async fn pr_comments(&self, number: u64) -> Result<Vec<PrComment>> {
        let args = [
            "api".to_owned(),
            "--paginate".to_owned(),
            self.scoped(&format!("repos/{{owner}}/{{repo}}/pulls/{number}/comments")),
        ];
        let raw = self.runner.run("gh", &args).await?;
        // `--paginate` concatenates one JSON array per page. We propagate a parse
        // error, since an empty list would wipe every synced comment.
        let mut items: Vec<ReviewCommentApi> = Vec::new();
        for page in serde_json::Deserializer::from_str(&raw).into_iter::<Vec<ReviewCommentApi>>() {
            items.extend(page.map_err(|err| CiError::Parse {
                what: "pr comments".to_owned(),
                message: err.to_string(),
            })?);
        }
        if items.is_empty() {
            return Ok(Vec::new());
        }
        // thread handles and resolution live only in GraphQL; on failure we
        // keep the comments with unresolvable threads
        let threads = self.review_threads(number).await.unwrap_or_default();
        Ok(items
            .into_iter()
            .map(|item| {
                let thread = threads.get(&item.id).cloned();
                let mut comment = item.into_comment();
                if let Some((thread_id, resolved)) = thread {
                    comment.thread_id = Some(thread_id);
                    comment.resolved = resolved;
                }
                comment
            })
            .collect())
    }

    async fn post_pr_comment(&self, new: &crate::ci::NewPrComment) -> Result<PrComment> {
        let mut args = vec![
            "api".to_owned(),
            "-X".to_owned(),
            "POST".to_owned(),
            self.scoped(&format!(
                "repos/{{owner}}/{{repo}}/pulls/{}/comments",
                new.number
            )),
            "-f".to_owned(),
            format!("body={}", new.body),
            "-f".to_owned(),
            format!("commit_id={}", new.head_oid),
            "-f".to_owned(),
            format!("path={}", new.path),
        ];
        // GitHub marks a whole-file comment with `subject_type=file` and no line or side
        let Some(line) = new.line else {
            args.push("-f".to_owned());
            args.push("subject_type=file".to_owned());
            let raw = self.runner.run("gh", &args).await?;
            return parse_posted(&raw);
        };
        args.push("-F".to_owned());
        args.push(format!("line={line}"));
        args.push("-f".to_owned());
        args.push(format!(
            "side={}",
            if new.new_side { "RIGHT" } else { "LEFT" }
        ));
        if let Some(start) = new.start_line {
            args.push("-F".to_owned());
            args.push(format!("start_line={start}"));
            args.push("-f".to_owned());
            args.push(format!(
                "start_side={}",
                if new.new_side { "RIGHT" } else { "LEFT" }
            ));
        }
        let raw = self.runner.run("gh", &args).await?;
        parse_posted(&raw)
    }

    async fn reply_pr_comment(
        &self,
        number: u64,
        remote_id: &str,
        body: &str,
    ) -> Result<PrComment> {
        let args = [
            "api".to_owned(),
            "-X".to_owned(),
            "POST".to_owned(),
            self.scoped(&format!(
                "repos/{{owner}}/{{repo}}/pulls/{number}/comments/{remote_id}/replies"
            )),
            "-f".to_owned(),
            format!("body={body}"),
        ];
        let raw = self.runner.run("gh", &args).await?;
        parse_posted(&raw)
    }

    async fn submit_pr_review(&self, review: &crate::ci::NewPrReview) -> Result<()> {
        let payload = review_payload(review);
        // gh reads nested JSON bodies from a file; argv fields can't express
        // arrays of objects
        let input = std::env::temp_dir().join(format!("diffler-review-{}.json", review.number));
        std::fs::write(&input, payload.to_string()).map_err(|err| crate::ci::CiError::Exec {
            cmd: "write review payload".to_owned(),
            message: err.to_string(),
        })?;
        let args = [
            "api".to_owned(),
            "-X".to_owned(),
            "POST".to_owned(),
            self.scoped(&format!(
                "repos/{{owner}}/{{repo}}/pulls/{}/reviews",
                review.number
            )),
            "--input".to_owned(),
            input.to_string_lossy().into_owned(),
        ];
        let result = self.runner.run("gh", &args).await;
        let _ = std::fs::remove_file(&input);
        result?;
        // the review payload has no slot for a whole-file comment, so we post each one after it
        for comment in review.comments.iter().filter(|c| c.line.is_none()) {
            self.post_pr_comment(comment).await?;
        }
        Ok(())
    }

    async fn resolve_pr_thread(&self, _number: u64, thread_id: &str, resolved: bool) -> Result<()> {
        // resolution is GraphQL-only
        let mutation = if resolved {
            "mutation($id:ID!){resolveReviewThread(input:{threadId:$id}){thread{id}}}"
        } else {
            "mutation($id:ID!){unresolveReviewThread(input:{threadId:$id}){thread{id}}}"
        };
        let args = [
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={mutation}"),
            "-f".to_owned(),
            format!("id={thread_id}"),
        ];
        self.runner.run("gh", &args).await.map(|_| ())
    }

    async fn update_pr_comment(&self, _number: u64, remote_id: &str, body: &str) -> Result<()> {
        let args = [
            "api".to_owned(),
            "-X".to_owned(),
            "PATCH".to_owned(),
            self.scoped(&format!(
                "repos/{{owner}}/{{repo}}/pulls/comments/{remote_id}"
            )),
            "-f".to_owned(),
            format!("body={body}"),
        ];
        self.runner.run("gh", &args).await.map(|_| ())
    }

    async fn delete_pr_comment(&self, _number: u64, remote_id: &str) -> Result<()> {
        let args = [
            "api".to_owned(),
            "-X".to_owned(),
            "DELETE".to_owned(),
            self.scoped(&format!(
                "repos/{{owner}}/{{repo}}/pulls/comments/{remote_id}"
            )),
        ];
        self.runner.run("gh", &args).await.map(|_| ())
    }

    async fn pr(&self, number: u64) -> Result<PullRequest> {
        let args = [
            "pr".to_owned(),
            "view".to_owned(),
            number.to_string(),
            "--json".to_owned(),
            "number,title,url,baseRefName,headRefName,headRefOid,author".to_owned(),
        ];
        let raw = self.gh(&args).await?;
        let pr: PrListItem = parse_json("pr", &raw)?;
        Ok(pr.into_pr())
    }

    async fn pr_conversation(&self, number: u64) -> Result<PrConversation> {
        let args = [
            "pr".to_owned(),
            "view".to_owned(),
            number.to_string(),
            "--json".to_owned(),
            "number,title,url,baseRefName,headRefName,headRefOid,author,body,state,isDraft,\
             labels,additions,deletions,changedFiles,comments,reviews,reviewRequests"
                .to_owned(),
        ];
        let raw = self.gh(&args).await?;
        let conversation: ConversationApi = parse_json("pr conversation", &raw)?;
        // we prefer the GraphQL list, which holds bot requests, and keep gh's own when GraphQL fails
        let handle = match self.pr_handle(number).await {
            Ok(handle) => Some(handle),
            Err(CiError::Exec { .. } | CiError::Parse { .. }) => None,
            Err(err) => return Err(err),
        };
        Ok(conversation.into_conversation(handle))
    }

    async fn post_pr_note(&self, new: &NewPrNote) -> Result<()> {
        let args = [
            "pr".to_owned(),
            "comment".to_owned(),
            new.number.to_string(),
            "--body".to_owned(),
            new.quoted_body(),
        ];
        self.gh(&args).await.map(|_| ())
    }

    async fn reviewer_candidates(&self, number: u64) -> Result<Vec<ReviewerCandidate>> {
        let (owner, name) = self.repo_slug().await?;
        let query = "query($owner:String!,$name:String!,$number:Int!){\
            repository(owner:$owner,name:$name){\
            pullRequest(number:$number){suggestedReviewers{reviewer{login}}}\
            assignableUsers(first:100){nodes{login}}}}";
        let args = [
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={query}"),
            "-f".to_owned(),
            format!("owner={owner}"),
            "-f".to_owned(),
            format!("name={name}"),
            "-F".to_owned(),
            format!("number={number}"),
        ];
        let raw = self.runner.run("gh", &args).await?;
        let page: CandidatesPage = parse_json("reviewer candidates", &raw)?;
        let mut candidates = page.into_candidates();
        // GitHub lists only users as assignable, so we add the Copilot bot ourselves
        candidates.insert(
            0,
            ReviewerCandidate {
                login: COPILOT_REVIEWER.to_owned(),
                suggested: false,
            },
        );
        Ok(candidates)
    }

    async fn request_reviewer(&self, number: u64, login: &str) -> Result<()> {
        if login == COPILOT_REVIEWER {
            return self.request_copilot_review(number).await;
        }
        let args = [
            "api".to_owned(),
            "-X".to_owned(),
            "POST".to_owned(),
            self.scoped(&format!(
                "repos/{{owner}}/{{repo}}/pulls/{number}/requested_reviewers"
            )),
            "-f".to_owned(),
            format!("reviewers[]={login}"),
        ];
        self.runner.run("gh", &args).await.map(|_| ())
    }

    async fn create_pr(&self, new: &crate::ci::NewPullRequest) -> Result<PullRequest> {
        let mut args = vec![
            "pr".to_owned(),
            "create".to_owned(),
            "--base".to_owned(),
            new.base.clone(),
            "--head".to_owned(),
            new.head.clone(),
            "--title".to_owned(),
            new.title.clone(),
            "--body".to_owned(),
            new.body.clone(),
        ];
        if new.draft {
            args.push("--draft".to_owned());
        }
        let raw = self.gh(&args).await?;
        // `gh pr create` prints only the new PR's url
        let number = pr_number_from_url(&raw).ok_or_else(|| CiError::Parse {
            what: "pr create".to_owned(),
            message: format!("no pull-request url in the output: {}", raw.trim()),
        })?;
        self.pr(number).await
    }

    async fn current_pr(&self) -> Result<Option<PullRequest>> {
        let Some(branch) = &self.branch else {
            return Ok(None);
        };
        // `gh pr view` exits non-zero when the branch has no PR
        let args = [
            "pr",
            "view",
            branch,
            "--json",
            "number,title,url,baseRefName,headRefOid",
        ]
        .map(str::to_owned);
        let Ok(raw) = self.gh(&args).await else {
            return Ok(None);
        };
        // a malformed response is an error, so it never reads as a PR-less branch
        let pr: PrView = parse_json("pr view", &raw)?;
        Ok(Some(PullRequest {
            number: pr.number,
            title: pr.title,
            url: (!pr.url.is_empty()).then_some(pr.url),
            base_ref: pr.base_ref_name,
            head_ref: pr.head_ref_name,
            head_oid: pr.head_ref_oid,
            author: String::new(),
        }))
    }
}

/// `uses` is set when the job calls a reusable workflow.
struct JobSpec {
    id: String,
    label: String,
    needs: Vec<String>,
    uses: Option<String>,
}

/// The `name:` that `gh run list` reports as `workflowName`.
fn workflow_name(yaml: &str) -> Option<String> {
    let value: serde_norway::Value = serde_norway::from_str(yaml).ok()?;
    value
        .get("name")
        .and_then(serde_norway::Value::as_str)
        .map(str::to_owned)
}

/// `jobs.<id>` in declaration order; `needs` is a scalar or a sequence.
fn parse_workflow(yaml: &str) -> Result<Vec<JobSpec>> {
    let value: serde_norway::Value = serde_norway::from_str(yaml).map_err(|e| CiError::Parse {
        what: "workflow YAML".into(),
        message: e.to_string(),
    })?;
    let jobs = value
        .get("jobs")
        .and_then(serde_norway::Value::as_mapping)
        .ok_or_else(|| CiError::Parse {
            what: "workflow YAML".into(),
            message: "no `jobs` mapping".into(),
        })?;

    let mut specs = Vec::new();
    for (key, job) in jobs {
        let Some(id) = key.as_str() else { continue };
        let label = job
            .get("name")
            .and_then(serde_norway::Value::as_str)
            .unwrap_or(id)
            .to_owned();
        specs.push(JobSpec {
            id: id.to_owned(),
            label,
            needs: needs_of(job),
            uses: job
                .get("uses")
                .and_then(serde_norway::Value::as_str)
                .map(str::to_owned),
        });
    }
    Ok(specs)
}

fn needs_of(job: &serde_norway::Value) -> Vec<String> {
    match job.get("needs") {
        Some(serde_norway::Value::String(one)) => vec![one.clone()],
        Some(serde_norway::Value::Sequence(many)) => many
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// GitHub's naming for a reusable workflow's job, under its caller.
fn scope(caller: &str, child: &str) -> String {
    format!("{caller} / {child}")
}

/// A local `./path` resolves at the run's commit, a remote one is `owner/repo/path@ref`.
fn reusable_contents_path(uses: &str, head_sha: &str) -> Option<String> {
    if let Some(local) = uses.strip_prefix("./") {
        return Some(format!(
            "repos/{{owner}}/{{repo}}/contents/{local}?ref={head_sha}"
        ));
    }
    let (path, git_ref) = uses.rsplit_once('@')?;
    let mut segments = path.splitn(3, '/');
    let owner = segments.next()?;
    let repo = segments.next()?;
    let file = segments.next()?;
    Some(format!(
        "repos/{owner}/{repo}/contents/{file}?ref={git_ref}"
    ))
}

/// The children no sibling needs: a downstream dependent attaches to these.
fn reusable_terminals(caller: &str, children: &[JobSpec]) -> Vec<String> {
    let needed: HashSet<&str> = children
        .iter()
        .flat_map(|c| c.needs.iter().map(String::as_str))
        .collect();
    children
        .iter()
        .filter(|c| !needed.contains(c.id.as_str()))
        .map(|c| scope(caller, &c.id))
        .collect()
}

fn resolve_dep(dep: &str, expanded: &HashMap<&str, (&str, Vec<JobSpec>)>) -> Vec<String> {
    match expanded.get(dep) {
        Some((label, children)) => reusable_terminals(label, children),
        None => vec![dep.to_owned()],
    }
}

/// A `${{ }}` name shows the run job's runtime name, or the scoped id until it exists.
fn child_display(scoped_id: &str, scoped_label: &str, jobs: &[RunJob]) -> String {
    if scoped_label.contains("${{") {
        return jobs
            .iter()
            .find(|j| job_matches(&j.name, scoped_id, scoped_label))
            .map_or_else(|| scoped_id.to_owned(), |j| j.name.clone());
    }
    scoped_label.to_owned()
}

/// Also matches a matrix leg `name (os)`, a reusable child `caller / child`,
/// and a `${{ }}` name by its prefix.
fn name_matches(run_job_name: &str, candidate: &str) -> bool {
    if let Some((prefix, _)) = candidate.split_once("${{") {
        return !prefix.is_empty() && run_job_name.starts_with(prefix);
    }
    run_job_name == candidate
        || run_job_name.starts_with(&format!("{candidate} ("))
        || run_job_name.starts_with(&format!("{candidate} / "))
}

fn job_matches(run_job_name: &str, id: &str, label: &str) -> bool {
    name_matches(run_job_name, label) || name_matches(run_job_name, id)
}

fn matching_run_jobs<'a>(id: &str, label: &str, jobs: &'a [RunJob]) -> Vec<&'a RunJob> {
    jobs.iter()
        .filter(|j| job_matches(&j.name, id, label))
        .collect()
}

/// Takes the worst status and longest span over `matches`, and keeps each
/// matrix leg in `legs` so the graph can show which one failed.
fn build_job(
    id: String,
    name: String,
    needs: Vec<JobId>,
    matches: &[&RunJob],
    now: time::OffsetDateTime,
) -> CiJob {
    let leg_status = |j: &RunJob| map_status(&j.status, j.conclusion.as_deref());
    let status = matches
        .iter()
        .map(|j| leg_status(j))
        .reduce(JobStatus::worse)
        .unwrap_or(JobStatus::Queued);
    let duration_secs = matches.iter().filter_map(|j| j.duration_secs(now)).max();
    let legs = if matches.len() > 1 {
        matches
            .iter()
            .map(|j| CiJobLeg {
                id: JobId(j.name.clone()),
                name: leg_label(&name, &j.name),
                status: leg_status(j),
                duration_secs: j.duration_secs(now),
            })
            .collect()
    } else {
        Vec::new()
    };
    CiJob {
        id: JobId(id),
        name,
        status,
        duration_secs,
        needs,
        legs,
    }
}

/// `build (Dockerfile.cuda, -cuda)` under a `build` root becomes
/// `Dockerfile.cuda, -cuda`; a name without that literal prefix stays whole.
fn leg_label(job_name: &str, run_job_name: &str) -> String {
    run_job_name
        .strip_prefix(job_name)
        .and_then(|rest| rest.strip_prefix(" ("))
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or(run_job_name)
        .to_owned()
}

fn map_status(status: &str, conclusion: Option<&str>) -> JobStatus {
    crate::ci::map_conclusion(conclusion).unwrap_or(match status {
        "in_progress" => JobStatus::Running,
        "completed" => JobStatus::Neutral,
        _ => JobStatus::Queued,
    })
}

fn job_finished(status: &str, conclusion: Option<&str>) -> bool {
    matches!(
        map_status(status, conclusion),
        JobStatus::Ok | JobStatus::Failed | JobStatus::Skipped | JobStatus::Neutral
    )
}

fn parse_created(raw: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339).ok()
}

fn split_response(raw: &str) -> (Option<u16>, Vec<&str>, String) {
    let mut lines = raw.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok());
    let mut headers = Vec::new();
    for line in lines.by_ref() {
        if line.trim().is_empty() {
            break;
        }
        headers.push(line);
    }
    (status, headers, lines.collect::<Vec<_>>().join("\n"))
}

fn header(headers: &[&str], name: &str) -> Option<String> {
    headers.iter().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

/// The REST runs response, whose field names differ from `gh run list --json`.
#[derive(Deserialize)]
struct RunsApi {
    workflow_runs: Vec<RunApi>,
}

#[derive(Deserialize)]
struct RunApi {
    id: u64,
    name: Option<String>,
    display_title: String,
    head_branch: String,
    head_sha: String,
    status: String,
    conclusion: Option<String>,
    created_at: String,
    html_url: String,
}

impl RunApi {
    fn into_run(self) -> CiRun {
        let workflow = self.name.unwrap_or_default();
        let name = if workflow.is_empty() {
            self.display_title.clone()
        } else {
            workflow
        };
        CiRun {
            id: RunId(self.id.to_string()),
            name,
            title: self.display_title,
            branch: self.head_branch,
            commit: self.head_sha,
            author: String::new(),
            created: parse_created(&self.created_at),
            status: map_status(&self.status, self.conclusion.as_deref()),
            url: Some(self.html_url),
            remote: None,
        }
    }
}

#[derive(Deserialize)]
struct JobList {
    jobs: Vec<RunJob>,
}

#[derive(Deserialize)]
struct RunView {
    jobs: Vec<RunJob>,
    #[serde(rename = "displayTitle")]
    display_title: String,
    #[serde(rename = "headBranch")]
    head_branch: String,
    #[serde(rename = "headSha")]
    head_sha: String,
    status: String,
    conclusion: Option<String>,
    #[serde(rename = "workflowName")]
    workflow_name: String,
    #[serde(rename = "createdAt")]
    created_at: String,
    url: String,
}

impl RunView {
    fn into_run(self, id: RunId) -> CiRun {
        CiRun {
            id,
            name: self.workflow_name,
            title: self.display_title,
            branch: self.head_branch,
            commit: self.head_sha,
            author: String::new(),
            created: parse_created(&self.created_at),
            status: map_status(&self.status, self.conclusion.as_deref()),
            url: Some(self.url),
            remote: None,
        }
    }
}

// reads both `gh run view --json jobs` (camelCase) and the REST jobs API (snake_case)
#[derive(Deserialize)]
struct RunJob {
    #[serde(rename = "databaseId", alias = "id")]
    database_id: u64,
    name: String,
    status: String,
    conclusion: Option<String>,
    #[serde(rename = "startedAt", alias = "started_at")]
    started_at: Option<String>,
    #[serde(rename = "completedAt", alias = "completed_at")]
    completed_at: Option<String>,
    #[serde(default)]
    steps: Vec<RunStep>,
}

impl RunJob {
    fn duration_secs(&self, now: time::OffsetDateTime) -> Option<i64> {
        // GitHub writes an unset time as `0001-01-01…`, which parses, so we check the year
        let real = |raw: &Option<String>| {
            raw.as_deref()
                .and_then(parse_created)
                .filter(|at| at.year() >= 2000)
        };
        let started = real(&self.started_at)?;
        let end = real(&self.completed_at).unwrap_or(now);
        Some((end - started).whole_seconds().max(0))
    }
}

#[derive(Deserialize)]
struct RunStep {
    name: String,
    status: String,
    conclusion: Option<String>,
    #[serde(rename = "startedAt", alias = "started_at")]
    started_at: Option<String>,
    #[serde(rename = "completedAt", alias = "completed_at")]
    completed_at: Option<String>,
}

impl RunStep {
    fn to_meta(&self) -> LogStepMeta {
        let started = self.started_at.as_deref().and_then(parse_created);
        let dur = started
            .zip(self.completed_at.as_deref().and_then(parse_created))
            .map(|(start, end)| (end - start).whole_seconds());
        // a step that never ran gets key 0 so it claims no log lines; its
        // `0001-…` start would otherwise swallow an earlier step's output
        let ran = started.is_some_and(|t| t.year() >= 2000);
        LogStepMeta {
            name: self.name.clone(),
            status: map_status(&self.status, self.conclusion.as_deref()),
            start_key: if ran {
                self.started_at.as_deref().map_or(0, ts_sort_key)
            } else {
                0
            },
            end_key: self.completed_at.as_deref().map_or(0, ts_sort_key),
            duration_secs: dur,
        }
    }
}

#[derive(Deserialize)]
struct ArtifactList {
    artifacts: Vec<ArtifactItem>,
}

#[derive(Deserialize)]
struct ArtifactItem {
    name: String,
    #[serde(rename = "size_in_bytes")]
    size_in_bytes: u64,
    expired: bool,
}

impl From<ArtifactItem> for Artifact {
    fn from(item: ArtifactItem) -> Self {
        Artifact {
            name: item.name,
            size_bytes: item.size_in_bytes,
            expired: item.expired,
        }
    }
}

/// The REST jobs response, for each job's `check_run_url`, which the
/// annotations endpoint needs and `gh run view --json jobs` omits.
#[derive(Deserialize)]
struct JobsApi {
    jobs: Vec<JobApi>,
}

fn parse_posted(raw: &str) -> Result<PrComment> {
    let item: ReviewCommentApi = parse_json("pr comment", raw)?;
    Ok(item.into_comment())
}

#[derive(Deserialize)]
struct ReviewCommentApi {
    id: u64,
    #[serde(default)]
    path: String,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    original_line: Option<u32>,
    #[serde(default)]
    start_line: Option<u32>,
    #[serde(default)]
    original_start_line: Option<u32>,
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    user: UserApi,
    #[serde(default)]
    in_reply_to_id: Option<u64>,
    #[serde(default)]
    created_at: String,
}

#[derive(Deserialize)]
struct RepoSlug {
    owner: RepoOwner,
    name: String,
}

#[derive(Deserialize)]
struct RepoOwner {
    login: String,
}

#[derive(Deserialize)]
struct ThreadsPage {
    data: ThreadsData,
}

#[derive(Deserialize)]
struct ThreadsData {
    repository: ThreadsRepo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadsRepo {
    pull_request: ThreadsPr,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadsPr {
    review_threads: ThreadsConn,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadsConn {
    page_info: ThreadsPageInfo,
    nodes: Vec<ThreadNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadsPageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadNode {
    id: String,
    is_resolved: bool,
    comments: Nodes<ThreadCommentNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadCommentNode {
    database_id: u64,
}

#[derive(Deserialize, Default)]
struct UserApi {
    #[serde(default)]
    login: String,
    #[serde(default, rename = "type")]
    kind: String,
}

impl UserApi {
    fn name(self) -> String {
        if self.kind == "Bot" {
            crate::ci::bot_login(self.login)
        } else {
            self.login
        }
    }
}

impl ReviewCommentApi {
    fn into_comment(self) -> PrComment {
        PrComment {
            id: self.id.to_string(),
            path: self.path,
            line: self.line.or(self.original_line),
            start_line: self.start_line.or(self.original_start_line),
            new_side: self.side.as_deref() != Some("LEFT"),
            body: self.body,
            author: self.user.name(),
            reply_to: self.in_reply_to_id.map(|id| id.to_string()),
            thread_id: None,
            resolved: false,
            at: created_epoch(&self.created_at),
        }
    }
}

#[derive(Serialize)]
struct ReviewCommentPayload {
    path: String,
    line: u32,
    side: &'static str,
    body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_side: Option<&'static str>,
}

#[derive(Serialize)]
struct ReviewPayload {
    commit_id: String,
    event: &'static str,
    comments: Vec<ReviewCommentPayload>,
    #[serde(skip_serializing_if = "String::is_empty")]
    body: String,
}

/// Line comments only: the reviews endpoint has no slot for a whole-file one,
/// so `submit_pr_review` posts those separately.
fn review_payload(review: &crate::ci::NewPrReview) -> serde_json::Value {
    let comments = review
        .comments
        .iter()
        .filter_map(|c| {
            let line = c.line?;
            let side = if c.new_side { "RIGHT" } else { "LEFT" };
            Some(ReviewCommentPayload {
                path: c.path.clone(),
                line,
                side,
                body: c.body.clone(),
                start_line: c.start_line,
                start_side: c.start_line.is_some().then_some(side),
            })
        })
        .collect();
    let event = match review.verdict {
        crate::ci::ReviewVerdict::Approve => "APPROVE",
        crate::ci::ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
        crate::ci::ReviewVerdict::Comment => "COMMENT",
    };
    let payload = ReviewPayload {
        commit_id: review.head_oid.clone(),
        event,
        comments,
        body: review.body.clone(),
    };
    #[allow(clippy::expect_used)]
    serde_json::to_value(payload).expect("wire payload of plain fields always serializes")
}

fn pr_number_from_url(output: &str) -> Option<u64> {
    output.split_whitespace().rev().find_map(|token| {
        let (_, tail) = token.rsplit_once("/pull/")?;
        tail.trim_end_matches('/').parse().ok()
    })
}

/// ISO-8601 → unix seconds; an unrecognized shape collapses to zero.
fn created_epoch(iso: &str) -> u64 {
    parse_created(iso)
        .and_then(|t| u64::try_from(t.unix_timestamp()).ok())
        .unwrap_or(0)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrListItem {
    number: u64,
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    base_ref_name: String,
    #[serde(default)]
    head_ref_name: String,
    #[serde(default)]
    head_ref_oid: String,
    /// A deleted account leaves no author.
    #[serde(default)]
    author: Option<AuthorApi>,
}

#[derive(Deserialize, Default)]
struct AuthorApi {
    #[serde(default)]
    login: String,
}

impl PrListItem {
    fn into_pr(self) -> PullRequest {
        PullRequest {
            number: self.number,
            title: self.title,
            url: (!self.url.is_empty()).then_some(self.url),
            base_ref: self.base_ref_name,
            head_ref: self.head_ref_name,
            head_oid: self.head_ref_oid,
            author: self.author.unwrap_or_default().login,
        }
    }
}

/// What one PR list row reads, shared by the repository listing and the search.
const PR_LISTING_FIELDS: &str = "number title url baseRefName headRefName headRefOid \
    author{login} isDraft reviewDecision additions deletions updatedAt \
    labels(first:100){nodes{name color}} comments{totalCount} \
    commits(last:1){nodes{commit{statusCheckRollup{state}}}}";

#[derive(Deserialize)]
struct PrListPage {
    data: PrListData,
}

#[derive(Deserialize)]
struct PrSearchPage {
    data: PrSearchData,
}

#[derive(Deserialize)]
struct PrSearchData {
    search: Nodes<PrListingApi>,
}

#[derive(Deserialize)]
struct PrListData {
    repository: PrListRepo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrListRepo {
    pull_requests: Nodes<PrListingApi>,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

impl<T> Default for Nodes<T> {
    fn default() -> Self {
        Self { nodes: Vec::new() }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrListingApi {
    #[serde(flatten)]
    pr: PrListItem,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    review_decision: Option<String>,
    additions: Option<u64>,
    deletions: Option<u64>,
    #[serde(default)]
    comments: CountApi,
    #[serde(default)]
    labels: Nodes<LabelApi>,
    #[serde(default)]
    commits: Nodes<CommitNode>,
    #[serde(default)]
    updated_at: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct CountApi {
    total_count: u64,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: RollupCommit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RollupCommit {
    status_check_rollup: Option<RollupApi>,
}

/// GitHub leaves skipped and neutral checks out of this rollup.
#[derive(Deserialize)]
struct RollupApi {
    state: String,
}

impl RollupApi {
    fn status(&self) -> JobStatus {
        match self.state.as_str() {
            "SUCCESS" => JobStatus::Ok,
            "FAILURE" | "ERROR" => JobStatus::Failed,
            _ => JobStatus::Running,
        }
    }
}

impl PrListingApi {
    fn into_listed(self) -> ListedPr {
        let review = match self.review_decision.as_deref() {
            Some("APPROVED") => Some(PrVerdict::Approved),
            Some("CHANGES_REQUESTED") => Some(PrVerdict::ChangesRequested),
            _ => None,
        };
        let checks = self
            .commits
            .nodes
            .last()
            .and_then(|node| node.commit.status_check_rollup.as_ref())
            .map(RollupApi::status);
        ListedPr {
            summary: PrSummary {
                draft: self.is_draft,
                checks,
                review,
                additions: self.additions,
                deletions: self.deletions,
                comments: Some(self.comments.total_count),
                labels: self.labels.nodes.into_iter().map(Label::from).collect(),
                updated: created_epoch(&self.updated_at),
            },
            pr: self.pr.into_pr(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConversationApi {
    #[serde(flatten)]
    pr: PrListItem,
    #[serde(default)]
    body: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    labels: Vec<LabelApi>,
    additions: Option<u64>,
    deletions: Option<u64>,
    changed_files: Option<u64>,
    #[serde(default)]
    comments: Vec<IssueCommentApi>,
    #[serde(default)]
    reviews: Vec<ReviewApi>,
    #[serde(default)]
    review_requests: Vec<ReviewRequestApi>,
}

#[derive(Deserialize)]
struct PrHandlePage {
    data: PrHandleData,
}

#[derive(Deserialize)]
struct PrHandleData {
    repository: PrHandleRepo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrHandleRepo {
    pull_request: PrHandleApi,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrHandleApi {
    id: String,
    review_requests: Nodes<ReviewRequestNode>,
    #[serde(default)]
    comments: Nodes<AuthorNode>,
    #[serde(default)]
    reviews: Nodes<AuthorNode>,
}

impl PrHandleApi {
    /// `gh pr view` leaves out whether an author is a bot, so we read it here.
    fn bot_logins(&self) -> HashSet<String> {
        self.comments
            .nodes
            .iter()
            .chain(&self.reviews.nodes)
            .filter_map(|node| node.author.as_ref())
            .filter(|author| author.typename == "Bot")
            .map(|author| author.login.clone())
            .collect()
    }
}

/// A deleted account leaves no author.
#[derive(Deserialize)]
struct AuthorNode {
    author: Option<TypedAuthor>,
}

#[derive(Deserialize)]
struct TypedAuthor {
    #[serde(rename = "__typename")]
    typename: String,
    login: String,
}

/// A request to a deleted account names no reviewer.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewRequestNode {
    requested_reviewer: Option<ReviewRequestApi>,
}

#[derive(Deserialize)]
struct NodeIdApi {
    node_id: String,
}

/// A user or a bot carries a `login`, a team only its `slug`.
#[derive(Deserialize)]
struct ReviewRequestApi {
    login: Option<String>,
    slug: Option<String>,
}

impl ReviewRequestApi {
    /// A team reads `@slug`, the way GitHub mentions one, so it never matches a
    /// user's login or fetches a user's avatar.
    fn reviewer(self) -> Option<String> {
        self.login.or_else(|| Some(format!("@{}", self.slug?)))
    }
}

#[derive(Deserialize)]
struct CandidatesPage {
    data: CandidatesData,
}

#[derive(Deserialize)]
struct CandidatesData {
    repository: CandidatesRepo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandidatesRepo {
    pull_request: CandidatesPr,
    assignable_users: Nodes<AuthorApi>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandidatesPr {
    #[serde(default)]
    suggested_reviewers: Vec<SuggestedApi>,
}

#[derive(Deserialize)]
struct SuggestedApi {
    reviewer: AuthorApi,
}

impl CandidatesPage {
    fn into_candidates(self) -> Vec<ReviewerCandidate> {
        let CandidatesRepo {
            pull_request,
            assignable_users,
        } = self.data.repository;
        let suggested = pull_request
            .suggested_reviewers
            .into_iter()
            .map(|s| (s.reviewer.login, true));
        let others = assignable_users.nodes.into_iter().map(|u| (u.login, false));
        let mut candidates: Vec<ReviewerCandidate> = Vec::new();
        for (login, suggested) in suggested.chain(others) {
            if !candidates.iter().any(|c| c.login == login) {
                candidates.push(ReviewerCandidate { login, suggested });
            }
        }
        candidates
    }
}

#[derive(Deserialize)]
struct LabelApi {
    name: String,
    #[serde(default)]
    color: String,
}

impl From<LabelApi> for Label {
    fn from(label: LabelApi) -> Self {
        Self::new(label.name, &label.color)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueCommentApi {
    id: String,
    #[serde(default)]
    author: AuthorApi,
    #[serde(default)]
    body: String,
    #[serde(default)]
    created_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewApi {
    id: String,
    #[serde(default)]
    author: AuthorApi,
    #[serde(default)]
    body: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    submitted_at: String,
}

impl ReviewApi {
    /// A dismissed or pending review has no verdict.
    fn verdict(&self) -> Option<PrVerdict> {
        match self.state.as_str() {
            "APPROVED" => Some(PrVerdict::Approved),
            "CHANGES_REQUESTED" => Some(PrVerdict::ChangesRequested),
            "COMMENTED" => Some(PrVerdict::Commented),
            _ => None,
        }
    }

    /// GitHub files a bare `COMMENTED` review for every batch of line
    /// comments, so we keep one only when it says something or decides something.
    fn into_note(self) -> Option<PrNote> {
        let verdict = match self.verdict()? {
            PrVerdict::Commented if self.body.trim().is_empty() => return None,
            verdict => verdict,
        };
        Some(PrNote {
            id: self.id,
            author: self.author.login,
            body: self.body,
            at: created_epoch(&self.submitted_at),
            verdict: Some(verdict),
            thread_id: None,
            reply_to: None,
        })
    }
}

impl ConversationApi {
    fn into_conversation(self, handle: Option<PrHandleApi>) -> PrConversation {
        let state = match self.state.as_str() {
            "MERGED" => PrState::Merged,
            "CLOSED" => PrState::Closed,
            _ if self.is_draft => PrState::Draft,
            _ => PrState::Open,
        };
        let author = self
            .pr
            .author
            .as_ref()
            .map(|author| author.login.clone())
            .unwrap_or_default();
        let mut timeline: Vec<&ReviewApi> = self.reviews.iter().collect();
        timeline.sort_by(|a, b| a.submitted_at.cmp(&b.submitted_at));
        let verdicts = timeline
            .into_iter()
            .filter_map(|review| Some((review.author.login.clone(), Some(review.verdict()?))));
        let bots = handle
            .as_ref()
            .map(PrHandleApi::bot_logins)
            .unwrap_or_default();
        let named = |login: String| {
            if bots.contains(&login) {
                crate::ci::bot_login(login)
            } else {
                login
            }
        };
        let requests = match handle {
            Some(handle) => handle
                .review_requests
                .nodes
                .into_iter()
                .filter_map(|node| node.requested_reviewer)
                .collect(),
            None => self.review_requests,
        };
        let requested = requests
            .into_iter()
            .filter_map(|request| Some((request.reviewer()?, None)));
        let reviewers = reviewers_from(&author, verdicts.chain(requested));
        let comments = self.comments.into_iter().map(|comment| PrNote {
            id: comment.id,
            author: named(comment.author.login),
            body: comment.body,
            at: created_epoch(&comment.created_at),
            verdict: None,
            thread_id: None,
            reply_to: None,
        });
        let reviews = self
            .reviews
            .into_iter()
            .filter_map(ReviewApi::into_note)
            .map(|note| PrNote {
                author: named(note.author),
                ..note
            });
        let mut notes: Vec<PrNote> = comments.chain(reviews).collect();
        notes.sort_by_key(|note| note.at);
        PrConversation {
            pr: self.pr.into_pr(),
            body: self.body,
            state,
            labels: self.labels.into_iter().map(Label::from).collect(),
            changed_files: self.changed_files,
            additions: self.additions,
            deletions: self.deletions,
            notes,
            reviewers,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrView {
    number: u64,
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    base_ref_name: String,
    #[serde(default)]
    head_ref_name: String,
    #[serde(default)]
    head_ref_oid: String,
}

#[derive(Deserialize)]
struct JobApi {
    check_run_url: String,
}

#[derive(Deserialize)]
struct AnnotationItem {
    annotation_level: Option<String>,
    title: Option<String>,
    message: Option<String>,
    path: Option<String>,
    start_line: Option<u64>,
}

impl From<AnnotationItem> for Annotation {
    fn from(item: AnnotationItem) -> Self {
        let level = match item.annotation_level.as_deref() {
            Some("failure") => AnnotationLevel::Failure,
            Some("warning") => AnnotationLevel::Warning,
            _ => AnnotationLevel::Notice,
        };
        Annotation {
            level,
            title: item.title.unwrap_or_default(),
            message: item.message.unwrap_or_default(),
            path: item.path.unwrap_or_default(),
            start_line: item.start_line,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ci::exec::test_support::RecordingRunner;
    use crate::ci::model::{DagSource, LogMode};

    const WORKFLOW: &str = r"
name: CI
on: push
jobs:
  lint:
    runs-on: ubuntu-latest
  test:
    needs: lint
    runs-on: ubuntu-latest
  publish:
    name: Publish
    needs: [lint, test]
    runs-on: ubuntu-latest
";

    const RELEASE_WORKFLOW: &str = r"
name: Release
on: push
jobs:
  publish:
    runs-on: ubuntu-latest
";

    // a caller with a reusable `deploy` job, which nests a `uses:` and a `${{ }}` job name
    const DEPLOY_WORKFLOW: &str = r"
name: Auth Service Deploy
on: push
jobs:
  audit:
    name: Audit dependencies
    runs-on: ubuntu-latest
  deploy:
    name: Build and deploy
    needs: audit
    uses: acme/ci-tooling/.github/workflows/app-deploy.yml@main
";

    const APP_DEPLOY_WORKFLOW: &str = r"
name: Build and Deploy Application
on:
  workflow_call:
jobs:
  prepare-deployment:
    runs-on: ubuntu-latest
  build-and-push:
    needs: [prepare-deployment]
    uses: acme/ci-tooling/.github/workflows/docker-build-push.yml@main
  deploy:
    name: Deploy to ${{ needs.prepare-deployment.outputs.env }}
    needs: [prepare-deployment, build-and-push]
    runs-on: ubuntu-latest
";

    /// A REST runs payload with one completed run on `branch`.
    fn runs_body(branch: &str) -> String {
        format!(
            r#"{{"total_count":1,"workflow_runs":[
              {{"id":42,"name":"CI","display_title":"fix things","head_branch":"{branch}",
               "head_sha":"abc1234","status":"completed","conclusion":"success",
               "created_at":"2026-06-18T10:00:00Z","url":"https://api/runs/42",
               "html_url":"https://gh/run/42"}}]}}"#
        )
    }

    fn ok_response(body: &str, etag: &str) -> String {
        format!("HTTP/2.0 200 OK\r\nETag: {etag}\r\nContent-Type: application/json\r\n\r\n{body}")
    }

    fn provider(responses: &[(&'static str, &str)]) -> GitHubProvider {
        GitHubProvider::new(
            Box::new(RecordingRunner::new(responses)),
            vec![WORKFLOW.to_owned()],
            None,
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
    }

    fn provider_with(runner: std::sync::Arc<RecordingRunner>) -> GitHubProvider {
        GitHubProvider::new(
            Box::new(runner),
            vec![WORKFLOW.to_owned()],
            None,
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
    }

    #[tokio::test]
    async fn list_runs_scopes_to_the_branch() {
        // the response only matches if the branch reached the query string
        let runs = GitHubProvider::new(
            Box::new(RecordingRunner::new(&[(
                "branch=feat/x",
                &ok_response(&runs_body("feat/x"), "W/\"a\""),
            )])),
            vec![WORKFLOW.to_owned()],
            Some("feat/x".to_owned()),
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
        .list_runs(10)
        .await
        .expect("runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].branch, "feat/x");
    }

    /// `gh` resolves a fork to its parent unless the call names the repo.
    #[tokio::test]
    async fn every_call_names_the_repo_the_remote_points_at() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[
            (
                "repos/mine/widgets/actions/runs",
                &ok_response(&runs_body("main"), "W/\"a\""),
            ),
            (
                "run view",
                r#"{"displayTitle":"cut","headBranch":"main","headSha":"abc",
                   "status":"completed","conclusion":"success","workflowName":"CI",
                   "createdAt":"2026-06-18T10:00:00Z","url":"https://gh/run/1","jobs":[]}"#,
            ),
            (
                "graphql",
                r#"{"data":{"repository":{"pullRequests":{"nodes":[]}}}}"#,
            ),
            (
                "pr view",
                r#"{"number":7,"title":"t","url":"https://gh/pr/7","baseRefName":"main",
                   "headRefName":"feat","headRefOid":"abc","author":{"login":"reviewer"}}"#,
            ),
            ("pr create", "https://gh/mine/widgets/pull/8"),
        ]));
        let provider = |branch: Option<&str>| {
            GitHubProvider::new(
                Box::new(runner.clone()),
                vec![WORKFLOW.to_owned()],
                branch.map(str::to_owned),
                YamlCache::default(),
                EtagCache::default(),
                Some("mine/widgets".to_owned()),
            )
        };
        provider(None).list_runs(10).await.expect("runs");
        provider(None)
            .run_detail(&RunId("1".to_owned()))
            .await
            .expect("detail");
        provider(None)
            .list_prs(&PrFilter::default())
            .await
            .expect("prs");
        provider(None).pr(7).await.expect("pr");
        provider(Some("feat")).current_pr().await.expect("current");
        provider(None)
            .create_pr(&crate::ci::NewPullRequest {
                base: "main".to_owned(),
                head: "feat".to_owned(),
                title: "t".to_owned(),
                body: String::new(),
                draft: false,
            })
            .await
            .expect("create");

        let calls = runner.calls();
        let api = calls
            .iter()
            .find(|c| c.contains("actions/runs"))
            .expect("api");
        assert!(
            api.contains("repos/mine/widgets/") && !api.contains("{owner}"),
            "the api path names the repo: {api}"
        );
        let listing = calls
            .iter()
            .find(|c| c.contains("pullRequests"))
            .expect("the listing query");
        assert!(
            listing.contains("owner=mine") && listing.contains("name=widgets"),
            "the listing names the repo: {listing}"
        );
        let subcommands: Vec<&String> = calls.iter().filter(|c| !c.starts_with("api")).collect();
        assert_eq!(subcommands.len(), 5, "{subcommands:?}");
        for call in subcommands {
            assert!(
                call.contains("-R mine/widgets"),
                "the call names the repo: {call}"
            );
        }
    }

    #[tokio::test]
    async fn an_unknown_remote_leaves_the_repo_to_gh() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[(
            "repos/{owner}/{repo}/actions/runs",
            &ok_response(&runs_body("main"), "W/\"a\""),
        )]));
        GitHubProvider::new(
            Box::new(runner.clone()),
            vec![WORKFLOW.to_owned()],
            None,
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
        .list_runs(10)
        .await
        .expect("runs");
        let call = runner.calls().first().cloned().unwrap_or_default();
        assert!(call.contains("{owner}"), "left for gh to expand: {call}");
        assert!(!call.contains("-R"), "{call}");
    }

    #[test]
    fn a_running_job_counts_from_its_start() {
        let now = parse_created("2026-06-20T00:05:00Z").expect("now");
        let job = |started: &str, completed: &str| RunJob {
            database_id: 1,
            name: "lint".into(),
            status: "in_progress".into(),
            conclusion: None,
            started_at: Some(started.to_owned()),
            completed_at: Some(completed.to_owned()),
            steps: Vec::new(),
        };

        let running = job("2026-06-20T00:00:00Z", "0001-01-01T00:00:00Z");
        assert_eq!(
            running.duration_secs(now),
            Some(300),
            "a job still going reads as the time it has taken so far"
        );

        let done = job("2026-06-20T00:00:00Z", "2026-06-20T00:00:42Z");
        assert_eq!(done.duration_secs(now), Some(42));

        let waiting = job("0001-01-01T00:00:00Z", "0001-01-01T00:00:00Z");
        assert_eq!(
            waiting.duration_secs(now),
            None,
            "a job that has not started has no time to show"
        );
    }

    #[tokio::test]
    async fn run_detail_builds_the_dag_from_the_runs_own_workflow() {
        let view = r#"{
          "displayTitle":"cut","headBranch":"main","headSha":"abc","status":"completed",
          "conclusion":"success","workflowName":"Release",
          "createdAt":"2026-06-18T10:00:00Z","url":"https://gh/run/9",
          "jobs":[{"databaseId":1,"name":"publish","status":"completed","conclusion":"success"}]
        }"#;
        let detail = GitHubProvider::new(
            Box::new(RecordingRunner::new(&[("run view", view)])),
            vec![WORKFLOW.to_owned(), RELEASE_WORKFLOW.to_owned()],
            None,
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
        .run_detail(&RunId("9".into()))
        .await
        .expect("detail");
        let ids: Vec<&str> = detail.jobs.iter().map(|j| j.id.0.as_str()).collect();
        assert_eq!(ids, ["publish"], "matched the Release workflow, not CI");
    }

    #[tokio::test]
    async fn an_unchanged_poll_replays_the_cached_runs_and_sends_the_etag() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[
            ("If-None-Match", "HTTP/2.0 304 Not Modified\r\n\r\n"),
            (
                "actions/runs",
                &ok_response(&runs_body("main"), "W/\"tag1\""),
            ),
        ]));
        let etags = EtagCache::default();
        let build = || {
            GitHubProvider::new(
                Box::new(runner.clone()),
                vec![WORKFLOW.to_owned()],
                None,
                YamlCache::default(),
                etags.clone(),
                None,
            )
        };
        let first = build().list_runs(10).await.expect("first");
        let second = build().list_runs(10).await.expect("second");
        assert_eq!(first, second, "a 304 yields the body we already had");
        assert_eq!(second.len(), 1);
        let sent = runner.calls();
        assert!(
            sent[0].contains("actions/runs") && !sent[0].contains("If-None-Match"),
            "nothing to be conditional about yet: {:?}",
            sent[0]
        );
        assert!(
            sent[1].contains("If-None-Match: W/\"tag1\""),
            "the second poll offers the etag: {:?}",
            sent[1]
        );
    }

    #[tokio::test]
    async fn a_failed_conditional_request_is_an_error_not_an_empty_list() {
        let err = provider(&[("actions/runs", "HTTP/2.0 401 Unauthorized\r\n\r\n")])
            .list_runs(10)
            .await;
        assert!(err.is_err(), "a 401 must not read as zero runs");
    }

    #[tokio::test]
    async fn list_runs_parses_the_rest_payload() {
        let runs = provider(&[("actions/runs", &ok_response(&runs_body("main"), "W/\"a\""))])
            .list_runs(10)
            .await
            .expect("runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, RunId("42".into()));
        assert_eq!(runs[0].name, "CI");
        assert_eq!(runs[0].branch, "main");
        assert_eq!(runs[0].status, JobStatus::Ok);
        assert_eq!(runs[0].url.as_deref(), Some("https://gh/run/42"));
        assert!(runs[0].created.is_some());
    }

    #[tokio::test]
    async fn run_detail_builds_dag_with_matrix_aggregation() {
        let view = r#"{
          "displayTitle":"fix things","headBranch":"main","headSha":"abc","status":"in_progress",
          "conclusion":null,"workflowName":"CI",
          "createdAt":"2026-06-18T10:00:00Z","url":"https://gh/run/42",
          "jobs":[
            {"databaseId":1,"name":"lint","status":"completed","conclusion":"success"},
            {"databaseId":2,"name":"test (ubuntu-latest)","status":"completed","conclusion":"success"},
            {"databaseId":3,"name":"test (windows-latest)","status":"in_progress","conclusion":null}
          ]
        }"#;
        let detail = provider(&[("run view", view)])
            .run_detail(&RunId("42".into()))
            .await
            .expect("detail");
        let ids: Vec<&str> = detail.jobs.iter().map(|j| j.id.0.as_str()).collect();
        assert_eq!(ids, ["lint", "test", "publish"]);
        assert_eq!(detail.jobs[2].name, "Publish");
        assert_eq!(
            detail.jobs[2].needs,
            vec![JobId("lint".into()), JobId("test".into())]
        );
        assert_eq!(detail.jobs[0].status, JobStatus::Ok, "lint succeeded");
        assert_eq!(detail.jobs[1].status, JobStatus::Running, "a test leg runs");
        assert_eq!(
            detail.jobs[2].status,
            JobStatus::Queued,
            "publish not started"
        );
    }

    // legs with an uneven number of parameters, since GitHub drops an empty
    // one from the run job's name
    const MATRIX_WORKFLOW: &str = r"
name: CI
on: push
jobs:
  build:
    runs-on: ubuntu-latest
    strategy:
      matrix:
        include:
          - file: Dockerfile.cuda
            suffix: '-cuda'
          - file: Dockerfile.gpu
  publish:
    needs: build
    runs-on: ubuntu-latest
";

    #[tokio::test]
    async fn run_detail_splits_a_real_matrix_job_into_legs() {
        let view = r#"{
          "displayTitle":"build images","headBranch":"main","headSha":"abc","status":"in_progress",
          "conclusion":null,"workflowName":"CI",
          "createdAt":"2026-06-18T10:00:00Z","url":"https://gh/run/42",
          "jobs":[
            {"databaseId":1,"name":"build (Dockerfile.cuda, -cuda)","status":"completed","conclusion":"success"},
            {"databaseId":2,"name":"build (Dockerfile.gpu)","status":"completed","conclusion":"success"},
            {"databaseId":3,"name":"publish","status":"queued","conclusion":null}
          ]
        }"#;
        let detail = GitHubProvider::new(
            Box::new(RecordingRunner::new(&[("run view", view)])),
            vec![MATRIX_WORKFLOW.to_owned()],
            None,
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
        .run_detail(&RunId("42".into()))
        .await
        .expect("detail");

        let ids: Vec<&str> = detail.jobs.iter().map(|j| j.id.0.as_str()).collect();
        assert_eq!(
            ids,
            ["build", "publish"],
            "one CiJob per YAML job, not per leg"
        );

        let build = &detail.jobs[0];
        assert_eq!(build.status, JobStatus::Ok);
        let leg_names: Vec<&str> = build.legs.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            leg_names,
            ["Dockerfile.cuda, -cuda", "Dockerfile.gpu"],
            "each leg's own parameters, uneven counts included"
        );
        let leg_ids: Vec<&str> = build.legs.iter().map(|l| l.id.0.as_str()).collect();
        assert_eq!(
            leg_ids,
            ["build (Dockerfile.cuda, -cuda)", "build (Dockerfile.gpu)"],
            "each leg keeps the run job it ran as, the key its log is fetched by"
        );
        assert!(
            build.legs.iter().all(|l| l.status == JobStatus::Ok),
            "each leg carries its own status: {:?}",
            build.legs
        );

        let publish = &detail.jobs[1];
        assert_eq!(
            publish.needs,
            vec![JobId("build".into())],
            "publish's need resolves to the job id, not a leg"
        );

        let model = crate::ci::to_model(&detail);
        let edges: Vec<(&str, &str)> = model
            .edges
            .iter()
            .map(|e| (e.from.0.as_str(), e.to.0.as_str()))
            .collect();
        assert_eq!(
            edges,
            [("build", "publish")],
            "the needs edge connects to the matrix root, not a leg"
        );
    }

    #[tokio::test]
    async fn run_detail_inlines_a_reusable_workflows_jobs_with_edges() {
        let view = r#"{
          "displayTitle":"deploy","headBranch":"main","headSha":"abc","status":"in_progress",
          "conclusion":null,"workflowName":"Auth Service Deploy",
          "createdAt":"2026-06-18T10:00:00Z","url":"https://gh/run/9",
          "jobs":[
            {"databaseId":1,"name":"Audit dependencies","status":"completed","conclusion":"success"},
            {"databaseId":2,"name":"Build and deploy / prepare-deployment","status":"completed","conclusion":"success"},
            {"databaseId":3,"name":"Build and deploy / build-and-push / build-and-push-to-registry","status":"in_progress","conclusion":null},
            {"databaseId":4,"name":"Build and deploy / Deploy to staging","status":"queued","conclusion":null}
          ]
        }"#;
        let detail = GitHubProvider::new(
            Box::new(RecordingRunner::new(&[
                ("run view", view),
                (
                    "contents/.github/workflows/app-deploy.yml",
                    APP_DEPLOY_WORKFLOW,
                ),
            ])),
            vec![DEPLOY_WORKFLOW.to_owned()],
            None,
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
        .run_detail(&RunId("9".into()))
        .await
        .expect("detail");

        let by_id = |id: &str| detail.jobs.iter().find(|j| j.id.0 == id).cloned();
        let ids: Vec<&str> = detail.jobs.iter().map(|j| j.id.0.as_str()).collect();
        assert_eq!(
            ids,
            [
                "audit",
                "Build and deploy / prepare-deployment",
                "Build and deploy / build-and-push",
                "Build and deploy / deploy"
            ],
            "the reusable `deploy` job is replaced by the fetched workflow's jobs"
        );

        // the entry child inherits the caller's upstream (`audit`)
        assert_eq!(
            by_id("Build and deploy / prepare-deployment")
                .unwrap()
                .needs,
            vec![JobId("audit".into())]
        );
        assert_eq!(
            by_id("Build and deploy / deploy").unwrap().needs,
            vec![
                JobId("Build and deploy / prepare-deployment".into()),
                JobId("Build and deploy / build-and-push".into())
            ]
        );
        assert_eq!(
            by_id("Build and deploy / deploy").unwrap().name,
            "Build and deploy / Deploy to staging"
        );
        assert_eq!(
            by_id("Build and deploy / build-and-push").unwrap().status,
            JobStatus::Running
        );
        assert_eq!(
            by_id("Build and deploy / prepare-deployment")
                .unwrap()
                .status,
            JobStatus::Ok
        );
        assert_eq!(by_id("audit").unwrap().status, JobStatus::Ok);
    }

    #[tokio::test]
    async fn reusable_workflows_fetch_once_across_provider_rebuilds() {
        let view = r#"{
          "displayTitle":"deploy","headBranch":"main","headSha":"abc","status":"in_progress",
          "conclusion":null,"workflowName":"Auth Service Deploy",
          "createdAt":"2026-06-18T10:00:00Z","url":"https://gh/run/9","jobs":[]
        }"#;
        let runner = std::sync::Arc::new(RecordingRunner::new(&[
            ("run view", view),
            (
                "contents/.github/workflows/app-deploy.yml",
                APP_DEPLOY_WORKFLOW,
            ),
        ]));
        let cache = YamlCache::default();
        for _ in 0..2 {
            GitHubProvider::new(
                Box::new(runner.clone()),
                vec![DEPLOY_WORKFLOW.to_owned()],
                None,
                cache.clone(),
                EtagCache::default(),
                None,
            )
            .run_detail(&RunId("9".into()))
            .await
            .expect("detail");
        }
        let fetches = runner
            .calls()
            .iter()
            .filter(|c| c.contains("contents/"))
            .count();
        assert_eq!(fetches, 1, "second poll served from the cache");
    }

    #[tokio::test]
    async fn job_log_resolves_an_inlined_reusable_child_node() {
        // the node id is the label-scoped child; the run job is the nested leaf,
        // matched by the `caller / child / ...` prefix
        let jobs = r#"{"jobs":[{"id":7,
            "name":"Build and deploy / build-and-push / build-and-push-to-registry",
            "status":"completed","conclusion":"success","steps":[]}]}"#;
        let chunk = provider(&[("runs/9/jobs", jobs), ("/logs", "pushed\n")])
            .job_log(
                &RunId("9".into()),
                &JobId("Build and deploy / build-and-push".into()),
                0,
            )
            .await
            .expect("log resolves for an inlined child");
        assert!(chunk.text.contains("pushed"));
    }

    #[tokio::test]
    async fn job_log_fetches_a_completed_job_from_the_rest_api() {
        // the REST jobs response uses `id` (not `databaseId`): the alias covers it
        let jobs = r#"{"jobs":[{"id":7,"name":"lint","status":"completed","conclusion":"success",
            "steps":[{"name":"Run x","status":"completed","conclusion":"success",
                      "started_at":"2026-06-20T00:00:00Z","completed_at":"2026-06-20T00:00:03Z"}]}]}"#;
        let chunk = provider(&[("runs/42/jobs", jobs), ("/logs", "line one\nline two\n")])
            .job_log(&RunId("42".into()), &JobId("lint".into()), 0)
            .await
            .expect("log");
        assert!(chunk.text.contains("line one"));
        assert!(chunk.done);
        assert_eq!(chunk.steps.len(), 1);
        assert_eq!(chunk.steps[0].duration_secs, Some(3));
        assert_eq!(chunk.next_offset, chunk.text.len() as u64);
    }

    #[tokio::test]
    async fn a_coloured_log_retries_when_gh_asks_to_allow_escapes() {
        let jobs = r#"{"jobs":[{"id":7,"name":"test","status":"completed","conclusion":"failure",
            "steps":[]}]}"#;
        let chunk = provider(&[
            ("runs/42/jobs", jobs),
            (ALLOW_ESCAPES, "\u{1b}[31mFAILED\u{1b}[0m\n"),
            (
                "/logs",
                "ERR:the response contains terminal escape sequences; pass --allow-escape-sequences to output it anyway",
            ),
        ])
        .job_log(&RunId("42".into()), &JobId("test".into()), 0)
        .await
        .expect("log");
        assert!(chunk.text.contains("FAILED"));
    }

    #[tokio::test]
    async fn job_log_fetches_the_matrix_leg_a_graph_node_names() {
        let jobs = r#"{"jobs":[
            {"id":11,"name":"build (3.11)","status":"completed","conclusion":"success","steps":[]},
            {"id":12,"name":"build (3.12)","status":"completed","conclusion":"failure","steps":[]}]}"#;
        let chunk = provider(&[
            ("runs/42/jobs", jobs),
            ("jobs/11/logs", "leg eleven\n"),
            ("jobs/12/logs", "leg twelve\n"),
        ])
        .job_log(&RunId("42".into()), &JobId("build (3.12)".into()), 0)
        .await
        .expect("log");
        assert!(chunk.text.contains("leg twelve"), "{chunk:?}");
    }

    #[tokio::test]
    async fn job_log_finds_a_job_the_workflow_renamed() {
        // the node is keyed `publish`; the run job answers to `Publish`, the
        // workflow's `name:` for it
        let jobs = r#"{"jobs":[{"id":9,"name":"Publish","status":"completed","conclusion":"success",
            "steps":[]}]}"#;
        let chunk = provider(&[("runs/42/jobs", jobs), ("/logs", "shipped\n")])
            .job_log(&RunId("42".into()), &JobId("publish".into()), 0)
            .await
            .expect("log");
        assert!(chunk.text.contains("shipped"), "{chunk:?}");
    }

    #[tokio::test]
    async fn job_log_in_progress_returns_live_steps_without_text() {
        // no `/logs` response stands in for the archive's mid-run 404
        let jobs = r#"{"jobs":[{"id":7,"name":"lint","status":"in_progress","conclusion":null,
            "steps":[{"name":"Run x","status":"in_progress","conclusion":null,
                      "started_at":"2026-06-20T00:00:00Z","completed_at":null}]}]}"#;
        let chunk = provider(&[("runs/42/jobs", jobs)])
            .job_log(&RunId("42".into()), &JobId("lint".into()), 0)
            .await
            .expect("log");
        assert!(chunk.text.is_empty(), "no log archive while running");
        assert!(!chunk.done, "keep polling until the job completes");
        assert_eq!(chunk.steps.len(), 1, "live step states are shown");
        assert_eq!(chunk.steps[0].status, JobStatus::Running);
    }

    #[tokio::test]
    async fn run_extras_collects_artifacts_and_annotations() {
        let artifacts = r#"{"artifacts":[
            {"name":"coverage","size_in_bytes":2048,"expired":false},
            {"name":"old-logs","size_in_bytes":10,"expired":true}
        ]}"#;
        let jobs = r#"{"jobs":[
            {"check_run_url":"https://api.github.com/repos/o/r/check-runs/99"}
        ]}"#;
        let annotations = r#"[
            {"annotation_level":"warning","title":"clippy","message":"unused import",
             "path":"src/lib.rs","start_line":12},
            {"annotation_level":"failure","title":"test","message":"assert failed",
             "path":"src/x.rs","start_line":null}
        ]"#;
        let extras = provider(&[
            ("artifacts", artifacts),
            ("/jobs", jobs),
            ("annotations", annotations),
        ])
        .run_extras(&RunId("42".into()))
        .await
        .expect("extras");
        assert_eq!(extras.artifacts.len(), 2);
        assert_eq!(extras.artifacts[0].name, "coverage");
        assert!(extras.artifacts[1].expired);
        assert_eq!(extras.annotations.len(), 2);
        assert_eq!(extras.annotations[0].level, AnnotationLevel::Warning);
        assert_eq!(extras.annotations[0].start_line, Some(12));
        assert_eq!(extras.annotations[1].level, AnnotationLevel::Failure);
    }

    #[tokio::test]
    async fn run_extras_degrades_to_artifacts_when_annotations_fail() {
        // the annotations call has no recorded response, so the mock errors
        let artifacts =
            r#"{"artifacts":[{"name":"coverage","size_in_bytes":2048,"expired":false}]}"#;
        let jobs =
            r#"{"jobs":[{"check_run_url":"https://api.github.com/repos/o/r/check-runs/99"}]}"#;
        let extras = provider(&[("artifacts", artifacts), ("/jobs", jobs)])
            .run_extras(&RunId("42".into()))
            .await
            .expect("extras never errors");
        assert_eq!(extras.artifacts.len(), 1);
        assert!(extras.annotations.is_empty(), "failed job is skipped");
    }

    #[tokio::test]
    async fn current_pr_parses_the_branch_pr() {
        let json = r#"{"number":28,"title":"Inline CI runs","url":"https://gh/pull/28","baseRefName":"main","headRefOid":"abc123"}"#;
        let pr = GitHubProvider::new(
            Box::new(RecordingRunner::new(&[("pr view feat/x", json)])),
            vec![],
            Some("feat/x".to_owned()),
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
        .current_pr()
        .await
        .expect("pr call");
        let pr = pr.expect("a pr");
        assert_eq!(pr.number, 28);
        assert_eq!(pr.url.as_deref(), Some("https://gh/pull/28"));
    }

    #[tokio::test]
    async fn current_pr_propagates_a_parse_failure_like_list_prs() {
        let err = GitHubProvider::new(
            Box::new(RecordingRunner::new(&[("pr view feat/x", "not json")])),
            vec![],
            Some("feat/x".to_owned()),
            YamlCache::default(),
            EtagCache::default(),
            None,
        )
        .current_pr()
        .await
        .expect_err("malformed body must not silently read as \"no PR\"");
        assert!(matches!(err, CiError::Parse { .. }));
    }

    #[tokio::test]
    async fn current_pr_is_none_without_a_branch() {
        let pr = provider(&[]).current_pr().await.expect("pr call");
        assert!(pr.is_none(), "no branch → no PR, no gh call");
    }

    #[tokio::test]
    async fn capabilities_are_config_dag_and_dump_logs() {
        let caps = provider(&[]).capabilities();
        assert_eq!(caps.dag, DagSource::ConfigFile);
        assert_eq!(caps.logs, LogMode::Dump);
    }

    #[tokio::test]
    async fn review_payload_carries_verdict_body_and_ranges() {
        let review = crate::ci::NewPrReview {
            number: 9,
            head_oid: "abc".into(),
            verdict: crate::ci::ReviewVerdict::RequestChanges,
            body: "hold on".into(),
            comments: vec![
                crate::ci::NewPrComment {
                    number: 9,
                    head_oid: "abc".into(),
                    path: "src/a.rs".into(),
                    line: Some(4),
                    start_line: None,
                    new_side: true,
                    counterpart: None,
                    body: "single".into(),
                },
                crate::ci::NewPrComment {
                    number: 9,
                    head_oid: "abc".into(),
                    path: "src/a.rs".into(),
                    line: Some(12),
                    start_line: Some(10),
                    new_side: false,
                    counterpart: None,
                    body: "range".into(),
                },
            ],
        };
        let payload = review_payload(&review);
        assert_eq!(payload["event"], "REQUEST_CHANGES");
        assert_eq!(payload["body"], "hold on");
        assert_eq!(payload["comments"][0].get("start_line"), None);
        assert_eq!(payload["comments"][1]["start_line"], 10);
        assert_eq!(payload["comments"][1]["start_side"], "LEFT");
        assert_eq!(payload["comments"][1]["line"], 12);

        // approve with nothing pending: no body key, empty comments
        let bare = crate::ci::NewPrReview {
            number: 9,
            head_oid: "abc".into(),
            verdict: crate::ci::ReviewVerdict::Approve,
            body: String::new(),
            comments: Vec::new(),
        };
        let payload = review_payload(&bare);
        assert_eq!(payload["event"], "APPROVE");
        assert_eq!(payload.get("body"), None);
    }

    fn whole_file_comment(number: u64, body: &str) -> crate::ci::NewPrComment {
        crate::ci::NewPrComment {
            number,
            head_oid: "abc".to_owned(),
            path: "src/a.rs".to_owned(),
            line: None,
            start_line: None,
            new_side: true,
            counterpart: None,
            body: body.to_owned(),
        }
    }

    #[test]
    fn review_payload_drops_a_whole_file_comment_the_reviews_endpoint_cannot_carry() {
        let review = crate::ci::NewPrReview {
            number: 9,
            head_oid: "abc".into(),
            verdict: crate::ci::ReviewVerdict::Comment,
            body: String::new(),
            comments: vec![
                crate::ci::NewPrComment {
                    number: 9,
                    head_oid: "abc".into(),
                    path: "src/a.rs".into(),
                    line: Some(4),
                    start_line: None,
                    new_side: true,
                    counterpart: None,
                    body: "a line".into(),
                },
                whole_file_comment(9, "about the whole file"),
            ],
        };
        let payload = review_payload(&review);
        let comments = payload["comments"].as_array().expect("comments array");
        assert_eq!(comments.len(), 1, "the whole-file entry has no slot here");
        assert_eq!(comments[0]["body"], "a line");
    }

    #[tokio::test]
    async fn a_line_comment_posts_its_line_and_side() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[(
            "pulls/9/comments",
            r#"{"id":1,"path":"src/a.rs","line":4,"side":"RIGHT","body":"a line",
               "user":{"login":"reviewer"},"created_at":"2026-01-01T00:00:00Z"}"#,
        )]));
        let provider = provider_with(runner.clone());
        let posted = provider
            .post_pr_comment(&crate::ci::NewPrComment {
                number: 9,
                head_oid: "abc".into(),
                path: "src/a.rs".into(),
                line: Some(4),
                start_line: None,
                new_side: true,
                counterpart: None,
                body: "a line".into(),
            })
            .await
            .expect("posted");
        assert_eq!(posted.line, Some(4));
        let call = runner.calls().remove(0);
        assert!(call.contains("line=4"), "{call}");
        assert!(call.contains("side=RIGHT"), "{call}");
        assert!(!call.contains("subject_type"), "{call}");
    }

    #[tokio::test]
    async fn a_whole_file_comment_posts_subject_type_file_with_no_line() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[(
            "pulls/9/comments",
            r#"{"id":2,"path":"src/a.rs","body":"about the whole file",
               "user":{"login":"reviewer"},"created_at":"2026-01-01T00:00:00Z"}"#,
        )]));
        let provider = provider_with(runner.clone());
        let posted = provider
            .post_pr_comment(&whole_file_comment(9, "about the whole file"))
            .await
            .expect("posted");
        assert_eq!(posted.line, None);
        let call = runner.calls().remove(0);
        assert!(call.contains("subject_type=file"), "{call}");
        assert!(!call.contains("line="), "{call}");
        assert!(!call.contains("side="), "{call}");
    }

    #[tokio::test]
    async fn submitting_a_review_posts_a_whole_file_comment_as_a_separate_call() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[
            ("pulls/9/reviews", "{}"),
            (
                "pulls/9/comments",
                r#"{"id":2,"path":"src/a.rs","body":"about the whole file",
                   "user":{"login":"reviewer"},"created_at":"2026-01-01T00:00:00Z"}"#,
            ),
        ]));
        let provider = provider_with(runner.clone());
        provider
            .submit_pr_review(&crate::ci::NewPrReview {
                number: 9,
                head_oid: "abc".into(),
                verdict: crate::ci::ReviewVerdict::Comment,
                body: String::new(),
                comments: vec![whole_file_comment(9, "about the whole file")],
            })
            .await
            .expect("submitted");
        let calls = runner.calls();
        assert!(
            calls.iter().any(|c| c.contains("reviews")),
            "the batched review still goes out: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c.contains("pulls/9/comments") && c.contains("subject_type=file")),
            "the whole-file comment follows as its own post: {calls:?}"
        );
    }

    #[tokio::test]
    async fn resolve_pr_thread_uses_the_matching_mutation() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[("graphql", "{}")]));
        let provider = GitHubProvider::new(
            Box::new(runner.clone()),
            vec![WORKFLOW.to_owned()],
            None,
            YamlCache::default(),
            EtagCache::default(),
            None,
        );
        provider
            .resolve_pr_thread(9, "T_1", true)
            .await
            .expect("resolve");
        provider
            .resolve_pr_thread(9, "T_1", false)
            .await
            .expect("unresolve");
        let calls = runner.calls();
        // "unresolveReviewThread" contains "resolveReviewThread": exclude it
        assert!(
            calls[0].contains("resolveReviewThread") && !calls[0].contains("unresolveReviewThread"),
            "{calls:?}"
        );
        assert!(calls[0].contains("id=T_1"), "{calls:?}");
        assert!(calls[1].contains("unresolveReviewThread"), "{calls:?}");
    }

    #[tokio::test]
    async fn pr_comments_join_graphql_thread_state() {
        let rest = r#"[{"id":100,"path":"a.rs","line":2,"side":"RIGHT",
            "body":"root","user":{"login":"alice"},"created_at":"2026-01-01T00:00:00Z"}]"#;
        let slug = r#"{"owner":{"login":"me"},"name":"repo"}"#;
        let threads = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{
            "pageInfo":{"hasNextPage":false,"endCursor":null},
            "nodes":[{"id":"T_9","isResolved":true,"comments":{"nodes":[{"databaseId":100}]}}]
        }}}}}"#;
        let provider = provider(&[
            ("pulls/9/comments", rest),
            ("repo view", slug),
            ("graphql", threads),
        ]);
        let comments = provider.pr_comments(9).await.expect("comments");
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].thread_id.as_deref(), Some("T_9"));
        assert!(comments[0].resolved);
    }

    #[tokio::test]
    async fn a_line_comment_from_a_bot_account_carries_the_bot_suffix() {
        let rest = r#"[{"id":100,"path":"a.rs","line":2,"side":"RIGHT","body":"use a constant",
            "user":{"login":"Copilot","type":"Bot"},"created_at":"2026-01-01T00:00:00Z"},
            {"id":101,"path":"a.rs","line":2,"side":"RIGHT","body":"agreed","in_reply_to_id":100,
            "user":{"login":"reviewer","type":"User"},"created_at":"2026-01-01T00:01:00Z"}]"#;
        let threads = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{
            "pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]}}}}}"#;
        let provider = provider(&[
            ("pulls/9/comments", rest),
            ("repo view", SLUG),
            ("graphql", threads),
        ]);
        let comments = provider.pr_comments(9).await.expect("comments");
        let authors: Vec<&str> = comments.iter().map(|c| c.author.as_str()).collect();
        assert_eq!(authors, ["Copilot[bot]", "reviewer"]);
    }

    #[tokio::test]
    async fn a_conversation_names_the_authors_graphql_types_as_bots() {
        let handle = r#"{"data":{"repository":{"pullRequest":{"id":"PR_7",
            "reviewRequests":{"nodes":[]},
            "comments":{"nodes":[{"author":{"__typename":"User","login":"reviewer"}}]},
            "reviews":{"nodes":[{"author":{"__typename":"Bot","login":"lead"}},{"author":null}]}}}}}"#;
        let conversation = provider(&[
            ("pr view 7", CONVERSATION),
            ("repo view", SLUG),
            ("graphql", handle),
        ])
        .pr_conversation(7)
        .await
        .expect("conversation");
        let authors: Vec<&str> = conversation
            .notes
            .iter()
            .map(|note| note.author.as_str())
            .collect();
        assert!(authors.contains(&"lead[bot]"), "{authors:?}");
        assert!(authors.contains(&"reviewer"), "{authors:?}");
        let reviewers: Vec<&str> = conversation
            .reviewers
            .iter()
            .map(|r| r.login.as_str())
            .collect();
        assert!(
            reviewers.contains(&"lead"),
            "a reviewer keeps the login a review request needs: {reviewers:?}"
        );
    }

    #[tokio::test]
    async fn pr_lookup_parses_the_head() {
        let json = r#"{"number":9,"title":"t","url":"u",
            "baseRefName":"main","headRefName":"feat/x",
            "headRefOid":"headsha","author":{"login":"alice"}}"#;
        let provider = provider(&[("pr view 9", json)]);
        let pr = provider.pr(9).await.expect("pr");
        assert_eq!(pr.head_oid, "headsha");
        assert_eq!(pr.base_ref, "main");
        assert_eq!(pr.head_ref, "feat/x");
    }

    const CONVERSATION: &str = r#"{"number":7,"title":"Add widgets","url":"https://github.com/acme/widgets/pull/7",
        "baseRefName":"main","headRefName":"feat/x","headRefOid":"abc","author":{"login":"author"},
        "body":"Adds widgets.","state":"OPEN","isDraft":true,"labels":[{"name":"stale"}],
        "additions":52,"deletions":3,"changedFiles":2,
        "comments":[{"id":"IC_2","author":{"login":"reviewer"},"body":"later","createdAt":"2026-08-02T00:00:00Z"}],
        "reviews":[
          {"id":"PRR_1","author":{"login":"reviewer"},"body":"","state":"COMMENTED","submittedAt":"2026-08-01T00:00:00Z"},
          {"id":"PRR_2","author":{"login":"lead"},"body":"","state":"APPROVED","submittedAt":"2026-08-03T00:00:00Z"},
          {"id":"PRR_3","author":{"login":"lead"},"body":"first","state":"COMMENTED","submittedAt":"2026-08-01T12:00:00Z"},
          {"id":"PRR_5","author":{"login":"lead"},"body":"","state":"COMMENTED","submittedAt":"2026-08-05T00:00:00Z"},
          {"id":"PRR_6","author":{"login":"gone"},"body":"","state":"DISMISSED","submittedAt":"2026-08-05T00:00:00Z"},
          {"id":"PRR_7","author":{"login":"critic"},"body":"","state":"APPROVED","submittedAt":"2026-08-06T00:00:00Z"},
          {"id":"PRR_8","author":{"login":"critic"},"body":"","state":"CHANGES_REQUESTED","submittedAt":"2026-08-02T12:00:00Z"},
          {"id":"PRR_4","author":{"login":"author"},"body":"","state":"COMMENTED","submittedAt":"2026-08-04T00:00:00Z"}],
        "reviewRequests":[{"__typename":"User","login":"peer"},{"__typename":"Team","name":"Core","slug":"core"}]}"#;

    const SLUG: &str = r#"{"owner":{"login":"acme"},"name":"widgets"}"#;

    const REQUESTS: &str = r#"{"data":{"repository":{"pullRequest":{"id":"PR_7","reviewRequests":{"nodes":[
        {"requestedReviewer":{"login":"peer"}},{"requestedReviewer":{"slug":"core"}},
        {"requestedReviewer":{"login":"copilot-pull-request-reviewer"}},{"requestedReviewer":null}]}}}}}"#;

    #[tokio::test]
    async fn a_conversation_keeps_comments_and_reviews_that_say_something_in_order() {
        let conversation = provider(&[
            ("pr view 7", CONVERSATION),
            ("repo view", SLUG),
            ("graphql", REQUESTS),
        ])
        .pr_conversation(7)
        .await
        .expect("conversation");
        assert_eq!(conversation.state, PrState::Draft);
        assert_eq!(conversation.labels, [Label::new("stale".to_owned(), "")]);
        assert_eq!(conversation.body, "Adds widgets.");
        assert_eq!(conversation.changed_files, Some(2));
        let notes: Vec<(&str, Option<PrVerdict>)> = conversation
            .notes
            .iter()
            .map(|note| (note.id.as_str(), note.verdict))
            .collect();
        assert_eq!(
            notes,
            [
                ("PRR_3", Some(PrVerdict::Commented)),
                ("IC_2", None),
                ("PRR_8", Some(PrVerdict::ChangesRequested)),
                ("PRR_2", Some(PrVerdict::Approved)),
                ("PRR_7", Some(PrVerdict::Approved)),
            ],
            "a bare COMMENTED review only wraps line comments"
        );
    }

    #[tokio::test]
    async fn a_conversation_names_each_reviewer_and_where_they_stand() {
        let conversation = provider(&[
            ("pr view 7", CONVERSATION),
            ("repo view", SLUG),
            ("graphql", REQUESTS),
        ])
        .pr_conversation(7)
        .await
        .expect("conversation");
        let reviewers: Vec<(&str, Option<PrVerdict>)> = conversation
            .reviewers
            .iter()
            .map(|r| (r.login.as_str(), r.verdict))
            .collect();
        assert_eq!(
            reviewers,
            [
                ("reviewer", Some(PrVerdict::Commented)),
                ("lead", Some(PrVerdict::Approved)),
                ("critic", Some(PrVerdict::Approved)),
                ("peer", None),
                ("@core", None),
                ("copilot-pull-request-reviewer", None),
            ],
            "reviews count in time order, an approval outlives a later comment, a dismissed review counts for nothing, and the author is no reviewer"
        );
    }

    #[tokio::test]
    async fn candidates_put_the_suggested_first_once() {
        let slug = r#"{"owner":{"login":"acme"},"name":"widgets"}"#;
        let page = r#"{"data":{"repository":{
            "pullRequest":{"suggestedReviewers":[{"reviewer":{"login":"lead"}}]},
            "assignableUsers":{"nodes":[{"login":"peer"},{"login":"lead"}]}}}}"#;
        let candidates = provider(&[("repo view", slug), ("graphql", page)])
            .reviewer_candidates(7)
            .await
            .expect("candidates");
        let shown: Vec<(&str, bool)> = candidates
            .iter()
            .map(|c| (c.login.as_str(), c.suggested))
            .collect();
        assert_eq!(
            shown,
            [
                ("copilot-pull-request-reviewer", false),
                ("lead", true),
                ("peer", false)
            ]
        );
    }

    #[tokio::test]
    async fn pending_requests_ask_graphql_for_bots_and_fall_back_to_gh() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[
            ("pr view 7", CONVERSATION),
            ("repo view", SLUG),
            (
                "graphql",
                "ERR:Fragment on Bot can't be spread inside RequestedReviewer",
            ),
        ]));
        let conversation = provider_with(std::sync::Arc::clone(&runner))
            .pr_conversation(7)
            .await
            .expect("the page still loads");
        let pending: Vec<&str> = conversation
            .reviewers
            .iter()
            .filter(|r| r.verdict.is_none())
            .map(|r| r.login.as_str())
            .collect();
        assert_eq!(pending, ["peer", "@core"]);
        let query = runner
            .calls()
            .into_iter()
            .find(|call| call.contains("graphql"))
            .expect("a graphql call");
        assert!(query.contains("... on Bot{login}"), "{query}");
    }

    #[tokio::test]
    async fn a_copilot_review_goes_through_graphql_with_the_bot_id() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[
            ("repo view", SLUG),
            (
                "copilot-pull-request-reviewer%5Bbot%5D",
                r#"{"node_id":"BOT_1"}"#,
            ),
            ("query($owner", REQUESTS),
        ]));
        provider_with(std::sync::Arc::clone(&runner))
            .request_reviewer(7, COPILOT_REVIEWER)
            .await
            .expect("requested");
        let calls = runner.calls();
        let mutation = calls.last().expect("a mutation");
        assert!(mutation.contains("requestReviews"), "{mutation}");
        assert!(
            mutation.contains("pr=PR_7") && mutation.contains("bot=BOT_1"),
            "{mutation}"
        );
        assert!(
            !calls
                .iter()
                .any(|call| call.contains("requested_reviewers")),
            "the REST endpoint ignores bots"
        );
    }

    #[tokio::test]
    async fn a_filter_searches_the_repo_and_reads_the_same_rows() {
        let found = r#"{"data":{"search":{"nodes":[
            {"number":7,"title":"Add widgets","author":{"login":"reviewer"},"isDraft":false,
             "commits":{"nodes":[]},"comments":{"totalCount":1},"labels":{"nodes":[]}}]}}}"#;
        let runner = std::sync::Arc::new(RecordingRunner::new(&[("graphql", found)]));
        let provider = GitHubProvider::new(
            Box::new(runner.clone()),
            Vec::new(),
            None,
            YamlCache::default(),
            EtagCache::default(),
            Some("acme/widgets".to_owned()),
        );
        let filter = PrFilter {
            preset: crate::ci::PrPreset::Review,
            drafts: crate::narrow::Narrow::Hide,
            ..PrFilter::default()
        };
        let listed = provider.list_prs(&filter).await.expect("search");
        assert_eq!(listed[0].pr.number, 7);
        assert_eq!(listed[0].summary.comments, Some(1));
        let call = runner.calls().join("\n");
        assert!(call.contains("search(type:ISSUE"), "{call}");
        assert!(
            call.contains(
                "q=repo:acme/widgets is:pr is:open sort:created-desc review-requested:@me draft:false"
            ),
            "{call}"
        );
    }

    #[tokio::test]
    async fn the_listing_summarizes_checks_review_size_and_comments() {
        let listing = r#"{"data":{"repository":{"pullRequests":{"nodes":[
            {"number":7,"title":"Add widgets","author":{"login":"reviewer"},
             "isDraft":true,"reviewDecision":"CHANGES_REQUESTED",
             "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"PENDING"}}}]},
             "additions":12,"deletions":3,"comments":{"totalCount":2},
             "labels":{"nodes":[{"name":"bug","color":"d73a4a"}]},"updatedAt":"2026-08-07T10:00:00Z"},
            {"number":8,"title":"Fix docs","author":{"login":"peer"},"reviewDecision":null,
             "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]},
             "comments":{"totalCount":0},"labels":{"nodes":[]}},
            {"number":9,"title":"No checks","author":null,
             "commits":{"nodes":[{"commit":{"statusCheckRollup":null}}]},
             "comments":{"totalCount":0},"labels":{"nodes":[]}}]}}}}"#;
        let listed = provider(&[("repo view", SLUG), ("graphql", listing)])
            .list_prs(&PrFilter::default())
            .await
            .expect("listing");
        let first = &listed[0].summary;
        assert_eq!(listed[0].pr.number, 7);
        assert!(first.draft);
        assert_eq!(first.checks, Some(JobStatus::Running));
        assert_eq!(first.review, Some(PrVerdict::ChangesRequested));
        assert_eq!((first.additions, first.deletions), (Some(12), Some(3)));
        assert_eq!(first.comments, Some(2));
        assert_eq!(first.labels, [Label::new("bug".to_owned(), "d73a4a")]);
        assert_eq!(first.labels[0].color, Some((0xd7, 0x3a, 0x4a)));
        assert_eq!(first.updated, 1_786_096_800);
        let second = &listed[1].summary;
        assert_eq!(second.checks, Some(JobStatus::Failed));
        assert_eq!(second.review, None);
        assert_eq!(
            listed[2].summary.checks, None,
            "a PR with no checks shows none"
        );
        assert_eq!(
            listed[2].pr.author, "",
            "a deleted author leaves the name empty"
        );
    }

    #[tokio::test]
    async fn a_request_posts_the_login_to_the_pull_request() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[]));
        provider_with(std::sync::Arc::clone(&runner))
            .request_reviewer(7, "peer")
            .await
            .expect("requested");
        let call = runner.calls().remove(0);
        assert!(
            call.contains(
                "-X POST repos/{owner}/{repo}/pulls/7/requested_reviewers -f reviewers[]=peer"
            ),
            "{call}"
        );
    }

    #[tokio::test]
    async fn a_reply_quotes_the_comment_it_answers() {
        let runner = std::sync::Arc::new(RecordingRunner::new(&[]));
        let parent = PrNote {
            id: "IC_2".to_owned(),
            author: "reviewer".to_owned(),
            body: "why?\nreally".to_owned(),
            at: 0,
            verdict: None,
            thread_id: None,
            reply_to: None,
        };
        provider_with(std::sync::Arc::clone(&runner))
            .post_pr_note(&NewPrNote {
                number: 7,
                body: "because".to_owned(),
                reply_to: Some(parent),
            })
            .await
            .expect("posted");
        let call = runner.calls().remove(0);
        assert!(
            call.contains("pr comment 7 --body @reviewer wrote:\n> why?\n> really\n\nbecause"),
            "{call}"
        );
    }
}

#[cfg(test)]
mod create_pr_tests {
    use super::*;
    use crate::ci::exec::test_support::RecordingRunner;
    use crate::ci::provider::NewPullRequest;
    use std::sync::Arc;

    const VIEWED: &str = r#"{"number":7,"title":"a title","url":"https://github.com/acme/widgets/pull/7",
        "baseRefName":"main","headRefName":"feat/x","headRefOid":"abc","author":{"login":"reviewer"}}"#;

    #[tokio::test]
    async fn create_passes_the_fields_and_resolves_the_new_number() {
        let runner = Arc::new(RecordingRunner::new(&[
            ("pr create", "https://github.com/acme/widgets/pull/7\n"),
            ("pr view", VIEWED),
        ]));
        let provider = GitHubProvider::new(
            Box::new(Arc::clone(&runner)),
            Vec::new(),
            Some("feat/x".to_owned()),
            YamlCache::default(),
            EtagCache::default(),
            None,
        );
        let pr = provider
            .create_pr(&NewPullRequest {
                base: "main".to_owned(),
                head: "feat/x".to_owned(),
                title: "a title".to_owned(),
                body: "a body".to_owned(),
                draft: true,
            })
            .await
            .expect("created");
        assert_eq!(pr.number, 7);
        let create = runner.calls().remove(0);
        for expected in ["--base main", "--head feat/x", "--title a title", "--draft"] {
            assert!(
                create.contains(expected),
                "{expected} missing from {create}"
            );
        }
    }

    #[test]
    fn a_number_is_read_from_the_url_the_command_prints() {
        assert_eq!(
            pr_number_from_url("https://github.com/acme/widgets/pull/12\n"),
            Some(12)
        );
        assert_eq!(pr_number_from_url("nothing useful here"), None);
    }
}
