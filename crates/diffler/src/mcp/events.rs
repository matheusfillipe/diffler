//! MCP Events: a client opens `events/stream` and receives each comment the
//! human writes, as notifications on that request's own response. A comment's
//! time is its cursor, so a client that reconnects with the last cursor it
//! saw gets the comments it missed.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rmcp::handler::server::common::schema_for_output;
use rmcp::model::{
    CustomNotification, CustomRequest, CustomResult, ErrorCode, NotificationMetaObject,
    ServerNotification,
};
use rmcp::service::{RequestContext, RoleServer, ServiceError};
use rmcp::{ErrorData, schemars};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use tokio::sync::broadcast::{self, error::RecvError};

use super::{ChannelKind, ChannelPush};

pub const EXTENSION: &str = "io.modelcontextprotocol/events";
pub const LIST: &str = "events/list";
pub const STREAM: &str = "events/stream";
pub const COMMENT_EVENT: &str = "review.comment";

/// The extension's own code for an event type the server does not have.
const NOT_FOUND: ErrorCode = ErrorCode(-32023);

/// Proxies commonly drop a stream that stays silent for a minute.
const MAX_HEARTBEAT: Duration = Duration::from_secs(30);
const MIN_HEARTBEAT: Duration = Duration::from_secs(1);

/// How many recent comments we keep for clients that reconnect.
const KEPT: usize = 256;

/// The comments the human writes, sent live to every agent session, with
/// the recent ones kept for replay.
#[derive(Clone)]
pub struct CommentFeed(Arc<Feed>);

struct Feed {
    live: broadcast::Sender<ChannelPush>,
    recent: Mutex<Recent>,
}

struct Recent {
    pushes: VecDeque<ChannelPush>,
    /// We hold every comment written after this moment.
    since: OffsetDateTime,
}

/// Where a stream starts: the comments a client missed, then live ones.
struct Resume {
    position: OffsetDateTime,
    truncated: bool,
    missed: Vec<ChannelPush>,
    live: broadcast::Receiver<ChannelPush>,
}

impl Default for CommentFeed {
    fn default() -> Self {
        Self(Arc::new(Feed {
            live: broadcast::Sender::new(16),
            recent: Mutex::new(Recent {
                pushes: VecDeque::new(),
                since: OffsetDateTime::now_utc(),
            }),
        }))
    }
}

impl CommentFeed {
    pub fn send(&self, push: ChannelPush) {
        let mut recent = self.recent();
        if recent.pushes.len() == KEPT
            && let Some(dropped) = recent.pushes.pop_front()
        {
            recent.since = dropped.comment.at;
        }
        recent.pushes.push_back(push.clone());
        // we ignore the error while no session listens, because we keep the push in `recent`
        let _ = self.0.live.send(push);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ChannelPush> {
        self.0.live.subscribe()
    }

    pub fn receiver_count(&self) -> usize {
        self.0.live.receiver_count()
    }

    fn recent(&self) -> MutexGuard<'_, Recent> {
        self.0.recent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// We subscribe under the same lock `send` holds, so no comment falls
    /// between the replay and the live stream.
    fn resume(&self, cursor: Option<&str>, floor: Option<OffsetDateTime>) -> Resume {
        let recent = self.recent();
        let live = self.0.live.subscribe();
        let newest = recent
            .pushes
            .back()
            .map_or(recent.since, |push| push.comment.at);
        let Some(cursor) = cursor else {
            return Resume {
                position: newest,
                truncated: false,
                missed: Vec::new(),
                live,
            };
        };
        let Some(after) = parse_cursor(cursor) else {
            return Resume {
                position: newest,
                truncated: true,
                missed: Vec::new(),
                live,
            };
        };
        let from = floor.map_or(after, |floor| floor.max(after));
        let skipped = recent
            .pushes
            .iter()
            .any(|push| push.comment.at > after && push.comment.at <= from);
        let position = from.max(recent.since);
        Resume {
            position,
            truncated: skipped || after < recent.since,
            missed: recent
                .pushes
                .iter()
                .filter(|push| push.comment.at > position)
                .cloned()
                .collect(),
            live,
        }
    }
}

fn cursor_at(at: OffsetDateTime) -> String {
    at.unix_timestamp_nanos().to_string()
}

fn parse_cursor(cursor: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(cursor.parse().ok()?).ok()
}

#[derive(Serialize, schemars::JsonSchema)]
struct CommentEvent {
    comment_id: String,
    kind: ChannelKind,
    /// The project tab it was written in.
    project: String,
    /// `path`, `path:line` or `path:start-end`; empty for a comment on no file.
    location: String,
    body: String,
}

pub fn list() -> CustomResult {
    CustomResult(json!({
        "resultType": "complete",
        "events": [{
            "name": COMMENT_EVENT,
            "description": "The human wrote a comment or a reply in diffler, meant for you. \
                            Do what it asks and answer it with reply_comment and its comment_id.",
            "delivery": ["push"],
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            },
            "payloadSchema": schema_for_output::<CommentEvent>(),
        }],
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamParams {
    name: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
    #[serde(default)]
    heartbeat_ms: Option<u64>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    max_age_ms: Option<u64>,
}

/// An `events/stream` request we accepted.
pub struct StreamRequest {
    heartbeat: Duration,
    cursor: Option<String>,
    max_age: Option<Duration>,
}

pub fn stream_request(request: &CustomRequest) -> Result<StreamRequest, ErrorData> {
    let params = request
        .params_as::<StreamParams>()
        .map_err(|error| ErrorData::invalid_params(error.to_string(), None))?
        .ok_or_else(|| ErrorData::invalid_params("missing params", None))?;
    if params.name != COMMENT_EVENT {
        return Err(ErrorData::new(
            NOT_FOUND,
            format!("unknown event type {:?}", params.name),
            Some(json!({ "kind": "event" })),
        ));
    }
    if params.arguments.is_some_and(|args| !args.is_empty()) {
        return Err(ErrorData::invalid_params(
            format!("{COMMENT_EVENT} takes no arguments"),
            None,
        ));
    }
    Ok(StreamRequest {
        heartbeat: params.heartbeat_ms.map_or(MAX_HEARTBEAT, |ms| {
            Duration::from_millis(ms).clamp(MIN_HEARTBEAT, MAX_HEARTBEAT)
        }),
        cursor: params.cursor,
        max_age: params.max_age_ms.map(Duration::from_millis),
    })
}

/// Sends the comments the client missed since its cursor, then live ones,
/// until the client goes away.
pub async fn stream(
    context: RequestContext<RoleServer>,
    feed: &CommentFeed,
    request: StreamRequest,
) -> Result<CustomResult, ErrorData> {
    let floor = request
        .max_age
        .and_then(|age| OffsetDateTime::now_utc().checked_sub(time::Duration::try_from(age).ok()?));
    let Resume {
        mut position,
        truncated,
        missed,
        mut live,
    } = feed.resume(request.cursor.as_deref(), floor);
    let heartbeat = request.heartbeat;
    let mut sent = notify(
        &context,
        "active",
        json!({
            "cursor": cursor_at(position),
            "truncated": truncated,
            "heartbeatMs": heartbeat.as_millis(),
        }),
    )
    .await;
    let mut missed = missed.into_iter();
    while sent.is_ok() {
        let next = if let Some(push) = missed.next() {
            Ok(Ok(push))
        } else {
            tokio::select! {
                () = context.ct.cancelled() => break,
                push = tokio::time::timeout(heartbeat, live.recv()) => push,
            }
        };
        sent = match next {
            Ok(Ok(push)) => {
                position = push.comment.at;
                notify(&context, "event", occurrence(&push)?).await
            }
            Ok(Err(RecvError::Lagged(_))) => continue,
            Ok(Err(RecvError::Closed)) => break,
            Err(_) => {
                let cursor = cursor_at(position);
                notify(&context, "heartbeat", json!({ "cursor": cursor })).await
            }
        };
    }
    Ok(CustomResult(json!({
        "resultType": "complete",
        "_meta": subscription(&context),
    })))
}

fn occurrence(push: &ChannelPush) -> Result<Value, ErrorData> {
    let comment = &push.comment;
    let timestamp = comment
        .at
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
    Ok(json!({
        // a thread's replies share its comment id, and clients drop an event
        // whose id they have already seen
        "eventId": format!("{}-{}", comment.comment_id, cursor_at(comment.at)),
        "name": COMMENT_EVENT,
        "timestamp": timestamp,
        "cursor": cursor_at(comment.at),
        "data": CommentEvent {
            comment_id: comment.comment_id.clone(),
            kind: comment.kind,
            project: push.project.clone(),
            location: comment.location.clone(),
            body: comment.body.clone(),
        },
    }))
}

fn subscription(context: &RequestContext<RoleServer>) -> NotificationMetaObject {
    let mut meta = NotificationMetaObject::new();
    meta.set_subscription_id(context.id.clone());
    meta
}

async fn notify(
    context: &RequestContext<RoleServer>,
    kind: &str,
    params: Value,
) -> Result<(), ServiceError> {
    let mut notification =
        CustomNotification::new(format!("notifications/events/{kind}"), Some(params));
    notification.extensions.insert(subscription(context));
    context
        .peer
        .send_notification(ServerNotification::CustomNotification(notification))
        .await
}
