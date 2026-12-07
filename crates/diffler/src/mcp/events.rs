//! MCP Events: a client opens `events/stream` and receives each comment the
//! human writes, as notifications on that request's own response.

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
}

pub fn granted_heartbeat(request: &CustomRequest) -> Result<Duration, ErrorData> {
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
    Ok(params.heartbeat_ms.map_or(MAX_HEARTBEAT, |ms| {
        Duration::from_millis(ms).clamp(MIN_HEARTBEAT, MAX_HEARTBEAT)
    }))
}

/// Sends pushes until the client goes away. We keep no history to replay,
/// so every cursor is null.
pub async fn stream(
    context: RequestContext<RoleServer>,
    mut pushes: broadcast::Receiver<ChannelPush>,
    heartbeat: Duration,
) -> Result<CustomResult, ErrorData> {
    let mut sent = notify(
        &context,
        "active",
        json!({ "cursor": null, "truncated": false, "heartbeatMs": heartbeat.as_millis() }),
    )
    .await;
    while sent.is_ok() {
        let push = tokio::select! {
            () = context.ct.cancelled() => break,
            push = tokio::time::timeout(heartbeat, pushes.recv()) => push,
        };
        sent = match push {
            Ok(Ok(push)) => notify(&context, "event", occurrence(&push)?).await,
            Ok(Err(RecvError::Lagged(_))) => continue,
            Ok(Err(RecvError::Closed)) => break,
            Err(_) => notify(&context, "heartbeat", json!({ "cursor": null })).await,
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
        "eventId": format!("{}-{}", comment.comment_id, comment.at.unix_timestamp_nanos()),
        "name": COMMENT_EVENT,
        "timestamp": timestamp,
        "cursor": null,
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
