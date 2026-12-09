//! Headless MCP coverage over a real fixture, `App`, axum/rmcp server and rmcp client.

// helper fns run outside #[test] fns, where clippy's test allowances don't reach
#![allow(clippy::expect_used)]

mod common;

use common::{Fixture, fixture};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use diffler::app::{App, Flow};
use diffler::config::LoadedConfig;
use diffler::event::AppEvent;
use diffler::mcp;
use diffler_core::review::Review;
use diffler_core::session::Anchor;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientConfig, ClientRequest, CustomRequest,
    ProtocolVersion, ServerResult,
};
use rmcp::service::ServiceError;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientLifecycleMode, ClientServiceExt as _, ServiceExt as _};
use serde_json::{Value, json};
use tokio::sync::mpsc::{self, UnboundedSender};

fn anchor_on_line_two() -> Anchor {
    Anchor {
        file: "src/lib.rs".to_owned(),
        line: Some(2),
        line_end: None,
        on_old_side: false,
        line_text: Some("    42".to_owned()),
        on_file: false,
    }
}

type McpClient = rmcp::service::RunningService<rmcp::RoleClient, ClientConfig>;

struct Harness {
    _fixture: Fixture,
    tx: UnboundedSender<AppEvent>,
    client: McpClient,
    channel: mcp::events::CommentFeed,
    port: u16,
}

/// The event pump mirrors the main loop's recv → `App::handle`.
async fn start(seed: impl FnOnce(&mut App)) -> Harness {
    let fixture = fixture();
    let review = Review::open(&fixture.root).expect("review");
    // we box the app so the harness future stays under clippy's future size limit
    let mut app = Box::new(App::new(review, LoadedConfig::default()));
    "human".clone_into(&mut app.author);
    seed(&mut app);

    let (tx, mut rx) = mpsc::unbounded_channel();
    let feedback_rx = app.feedback_tx.subscribe();
    let channel = mcp::events::CommentFeed::default();
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if app.handle(event) == Flow::Quit {
                break;
            }
        }
    });
    let handle = mcp::spawn_mcp(tx.clone(), feedback_rx, channel.clone(), 0).expect("mcp server");

    let transport =
        StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{}/mcp", handle.port));
    let client = ClientConfig::default()
        .serve(transport)
        .await
        .expect("client");
    Harness {
        _fixture: fixture,
        tx,
        client,
        channel,
        port: handle.port,
    }
}

async fn call(client: &McpClient, tool: &str, args: Value) -> CallToolResult {
    let arguments = match args {
        Value::Object(map) => Some(map),
        _ => None,
    };
    let mut params = CallToolRequestParams::new(tool.to_owned());
    if let Some(arguments) = arguments {
        params = params.with_arguments(arguments);
    }
    client.call_tool(params).await.expect("tool call")
}

fn structured(result: &CallToolResult) -> &Value {
    result
        .structured_content
        .as_ref()
        .expect("structured content")
}

fn send_key(tx: &UnboundedSender<AppEvent>, c: char) {
    let modifiers = if c.is_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    tx.send(AppEvent::Key(KeyEvent::new(KeyCode::Char(c), modifiers)))
        .expect("send key");
}

#[tokio::test]
async fn the_review_prompt_is_listed_and_carries_the_workflow() {
    let harness = start(|_| {}).await;
    let prompts = harness
        .client
        .list_prompts(Option::default())
        .await
        .expect("list prompts")
        .prompts;
    let names: Vec<&str> = prompts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["critique", "review", "walkthrough"]);

    let result = harness
        .client
        .get_prompt(rmcp::model::GetPromptRequestParams::new("review"))
        .await
        .expect("get prompt");
    let text = format!("{:?}", result.messages);
    for step in [
        "review_status",
        "get_comments",
        "reply_comment",
        "wait_for_feedback",
        "publish_walkthrough",
    ] {
        assert!(text.contains(step), "prompt walks through {step}");
    }
}

#[tokio::test]
async fn the_walkthrough_prompt_carries_publish_and_wait() {
    let harness = start(|_| {}).await;
    let result = harness
        .client
        .get_prompt(rmcp::model::GetPromptRequestParams::new("walkthrough"))
        .await
        .expect("get prompt");
    let text = format!("{:?}", result.messages);
    for step in ["review_status", "publish_walkthrough", "wait_for_feedback"] {
        assert!(text.contains(step), "prompt walks through {step}");
    }
}

#[tokio::test]
async fn the_critique_prompt_carries_add_comment_and_never_submit() {
    let harness = start(|_| {}).await;
    let result = harness
        .client
        .get_prompt(rmcp::model::GetPromptRequestParams::new("critique"))
        .await
        .expect("get prompt");
    let text = format!("{:?}", result.messages);
    for step in ["review_status", "get_diff", "add_comment", "as_human"] {
        assert!(text.contains(step), "prompt walks through {step}");
    }
    assert!(
        text.contains("never submit"),
        "prompt says it never submits"
    );
}

#[tokio::test]
async fn review_status_reflects_the_fixture() {
    let harness = start(|_| {}).await;
    let result = call(&harness.client, "review_status", Value::Null).await;
    let status = structured(&result);
    assert_eq!(status["repo"], "fixture");
    assert_eq!(status["branch"], "main");
    assert_eq!(status["oid7"].as_str().expect("oid7").len(), 7);
    assert_eq!(status["files_changed"][0]["path"], "src/lib.rs");
    assert_eq!(status["files_changed"][0]["status"], "modified");
    assert_eq!(status["files_changed"][0]["viewed"], false);
    assert_eq!(status["open_comments"], 0);
    assert_eq!(status["feedback_epoch"], 0);
}

#[tokio::test]
async fn get_diff_returns_unified_text_and_rejects_unknown_files() {
    let harness = start(|_| {}).await;
    let result = call(&harness.client, "get_diff", json!({ "file": "src/lib.rs" })).await;
    let diff = structured(&result)["diff"].as_str().expect("diff text");
    assert!(diff.contains("--- a/src/lib.rs"));
    assert!(diff.contains("+++ b/src/lib.rs"));
    assert!(diff.contains("-    41"));
    assert!(diff.contains("+    42"));

    let err = harness
        .client
        .call_tool(
            CallToolRequestParams::new("get_diff").with_arguments(
                json!({ "file": "nope.rs" })
                    .as_object()
                    .expect("object")
                    .clone(),
            ),
        )
        .await;
    assert!(err.is_err(), "unknown file must be a tool error: {err:?}");
}

#[tokio::test]
async fn comment_lifecycle_reply_resolve_and_viewed() {
    let harness = start(|app| {
        app.review
            .session
            .add_comment(anchor_on_line_two(), "human", "why 42?");
        app.review.save().expect("save");
    })
    .await;

    let result = call(&harness.client, "get_comments", json!({})).await;
    let comments = structured(&result)["comments"]
        .as_array()
        .expect("comments")
        .clone();
    assert_eq!(comments.len(), 1);
    let comment = &comments[0];
    assert_eq!(comment["file"], "src/lib.rs");
    assert_eq!(comment["line"], 2);
    assert_eq!(comment["side"], "new");
    assert_eq!(comment["status"], "open");
    assert_eq!(comment["body"], "why 42?");
    assert_eq!(comment["outdated"], false);
    let context = comment["context"].as_str().expect("context");
    assert!(context.contains("-    41"));
    assert!(context.contains("+    42"));
    let id = comment["id"].as_str().expect("id").to_owned();

    let result = call(
        &harness.client,
        "reply_comment",
        json!({ "id": id, "body": "it is the answer" }),
    )
    .await;
    assert_eq!(structured(&result)["ok"], true);
    assert_eq!(structured(&result)["status"], "replied");

    let result = call(
        &harness.client,
        "propose_resolve",
        json!({ "id": id, "note": "fixed upstream" }),
    )
    .await;
    assert_eq!(structured(&result)["status"], "replied");
    let result = call(
        &harness.client,
        "get_comments",
        json!({ "status": "replied" }),
    )
    .await;
    let comments = &structured(&result)["comments"];
    assert_eq!(comments[0]["replies"][0]["author"], "agent");
    assert_eq!(comments[0]["replies"][0]["body"], "it is the answer");
    assert_eq!(
        comments[0]["replies"][1],
        serde_json::Value::Null,
        "the answer stands alone, with no summary of itself under it"
    );

    let result = call(
        &harness.client,
        "mark_viewed",
        json!({ "file": "src/lib.rs" }),
    )
    .await;
    assert_eq!(structured(&result)["ok"], true);
    let result = call(&harness.client, "review_status", Value::Null).await;
    let status = structured(&result);
    assert_eq!(status["files_changed"][0]["viewed"], true);
    assert_eq!(status["open_comments"], 0);
    assert_eq!(status["replied_comments"], 1);

    let err = harness
        .client
        .call_tool(
            CallToolRequestParams::new("reply_comment").with_arguments(
                json!({ "id": "nope", "body": "?" })
                    .as_object()
                    .expect("object")
                    .clone(),
            ),
        )
        .await;
    assert!(err.is_err(), "unknown id must be a tool error: {err:?}");
}

// `parse_status` lives in the tool layer, so only a real client call
// exercises the rejection.
#[tokio::test]
async fn get_comments_with_invalid_status_is_a_tool_error() {
    let harness = start(|_| {}).await;
    let err = harness
        .client
        .call_tool(
            CallToolRequestParams::new("get_comments").with_arguments(
                json!({ "status": "bogus" })
                    .as_object()
                    .expect("object")
                    .clone(),
            ),
        )
        .await;
    assert!(err.is_err(), "invalid status must be a tool error: {err:?}");
}

#[tokio::test]
async fn comment_payloads_carry_range_and_old_side_anchors() {
    let harness = start(|app| {
        // outdated detection checks the range's end line, "}"
        app.review.session.add_comment(
            Anchor {
                file: "src/lib.rs".to_owned(),
                line: Some(1),
                line_end: Some(3),
                on_old_side: false,
                line_text: Some("}".to_owned()),
                on_file: false,
            },
            "human",
            "whole function",
        );
        app.review.session.add_comment(
            Anchor {
                file: "src/lib.rs".to_owned(),
                line: Some(2),
                line_end: None,
                on_old_side: true,
                line_text: Some("    41".to_owned()),
                on_file: false,
            },
            "human",
            "why drop 41?",
        );
    })
    .await;

    let result = call(&harness.client, "get_comments", json!({})).await;
    let comments = structured(&result)["comments"]
        .as_array()
        .expect("comments")
        .clone();
    assert_eq!(comments.len(), 2);
    let by_body = |body: &str| {
        comments
            .iter()
            .find(|c| c["body"] == body)
            .expect("comment present")
    };

    let range = by_body("whole function");
    assert_eq!(range["line"], 1);
    assert_eq!(range["line_end"], 3);
    assert_eq!(range["side"], "new");
    assert_eq!(range["outdated"], false);

    let old_side = by_body("why drop 41?");
    assert_eq!(old_side["line"], 2);
    assert_eq!(old_side["line_end"], Value::Null);
    assert_eq!(old_side["side"], "old");
    assert_eq!(old_side["outdated"], false);
    let context = old_side["context"].as_str().expect("context");
    assert!(context.contains("-    41"), "old-side context: {context}");
    assert!(context.contains("+    42"), "old-side context: {context}");
}

#[tokio::test]
async fn wait_for_feedback_unblocks_on_the_send_key() {
    let harness = start(|app| {
        app.review
            .session
            .add_comment(anchor_on_line_two(), "human", "why 42?");
    })
    .await;

    let waiter = {
        let client = std::sync::Arc::new(harness.client);
        let cloned = std::sync::Arc::clone(&client);
        let task = tokio::spawn(async move {
            cloned
                .call_tool(
                    CallToolRequestParams::new("wait_for_feedback").with_arguments(
                        json!({ "since_epoch": 0, "timeout_seconds": 30 })
                            .as_object()
                            .expect("object")
                            .clone(),
                    ),
                )
                .await
                .expect("wait_for_feedback")
        });
        (client, task)
    };
    let (client, task) = waiter;

    // nothing signals when the poll has subscribed, so we check it stays
    // blocked across a window
    for _ in 0..40 {
        assert!(!task.is_finished(), "the poll must block until the bump");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    send_key(&harness.tx, 'Z');

    let result = task.await.expect("join");
    let payload = structured(&result);
    assert_eq!(payload["timed_out"], false);
    assert_eq!(payload["epoch"], 1);
    let comments = payload["comments"].as_array().expect("comments");
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0]["body"], "why 42?");
    drop(client);
}

#[tokio::test]
async fn report_activity_is_callable_over_mcp() {
    let harness = start(|_| {}).await;
    let result = call(
        &harness.client,
        "report_activity",
        json!({ "focus": "writing the walkthrough", "file": "src/lib.rs" }),
    )
    .await;
    assert_eq!(structured(&result)["ok"], true);
}

#[tokio::test]
async fn wait_for_feedback_times_out_without_feedback() {
    let harness = start(|_| {}).await;
    let result = call(
        &harness.client,
        "wait_for_feedback",
        json!({ "timeout_seconds": 1 }),
    )
    .await;
    let payload = structured(&result);
    assert_eq!(payload["timed_out"], true);
    assert_eq!(payload["epoch"], 0);
}

#[derive(Clone)]
struct ChannelListener(UnboundedSender<rmcp::model::CustomNotification>);

impl rmcp::ClientHandler for ChannelListener {
    fn on_custom_notification(
        &self,
        mut notification: rmcp::model::CustomNotification,
        context: rmcp::service::NotificationContext<rmcp::RoleClient>,
    ) -> impl Future<Output = ()> + Send + '_ {
        notification.extensions = context.extensions;
        let _ = self.0.send(notification);
        std::future::ready(())
    }
}

async fn wait_for_subscribers(channel: &mcp::events::CommentFeed, count: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while channel.receiver_count() != count {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the session forwarders settle");
}

#[tokio::test]
async fn a_channel_push_reaches_a_connected_session_until_it_closes() {
    let harness = start(|_| {}).await;
    let (seen_tx, mut seen) = mpsc::unbounded_channel();
    let transport =
        StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{}/mcp", harness.port));
    let listener = ChannelListener(seen_tx)
        .serve(transport)
        .await
        .expect("listener");
    let info = listener.peer_info().expect("server info");
    let experimental = info.capabilities.experimental.as_ref();
    assert!(experimental.is_some_and(|caps| caps.contains_key(mcp::CHANNEL_CAPABILITY)));

    // each session subscribes once the client says it is initialized
    wait_for_subscribers(&harness.channel, 2).await;
    harness.channel.send(reply_push("why 42?"));

    let notification = within(seen.recv()).await;
    assert_eq!(notification.method, mcp::CHANNEL_METHOD);
    let params = notification.params.expect("params");
    assert_eq!(
        params["content"],
        "reply on src/lib.rs:2 [widgets]\nwhy 42?"
    );
    assert_eq!(params["meta"]["comment_id"], "c1");
    assert_eq!(params["meta"]["kind"], "reply");

    let result = listener
        .call_tool(CallToolRequestParams::new("channel_ack"))
        .await
        .expect("channel_ack");
    assert_eq!(structured(&result)["ok"], true);

    listener.cancel().await.expect("listener closes");
    wait_for_subscribers(&harness.channel, 1).await;
}

struct EventsHarness {
    client: EventsClient,
    seen: mpsc::UnboundedReceiver<rmcp::model::CustomNotification>,
    app: mpsc::UnboundedReceiver<AppEvent>,
    channel: mcp::events::CommentFeed,
    port: u16,
}

async fn start_events() -> EventsHarness {
    let (tx, app) = mpsc::unbounded_channel();
    let (_, feedback_rx) = tokio::sync::watch::channel(0);
    let channel = mcp::events::CommentFeed::default();
    let handle = mcp::spawn_mcp(tx, feedback_rx, channel.clone(), 0).expect("mcp server");
    let (client, seen) = connect_events(handle.port).await;
    EventsHarness {
        client,
        seen,
        app,
        channel,
        port: handle.port,
    }
}

type EventsClient = rmcp::service::RunningService<rmcp::RoleClient, ChannelListener>;

async fn connect_events(
    port: u16,
) -> (
    EventsClient,
    mpsc::UnboundedReceiver<rmcp::model::CustomNotification>,
) {
    let (seen_tx, seen) = mpsc::unbounded_channel();
    let client = ChannelListener(seen_tx)
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{port}/mcp")),
            ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        )
        .await
        .expect("client");
    (client, seen)
}

async fn open_stream(
    client: &EventsClient,
    params: Value,
) -> rmcp::service::RequestHandle<rmcp::RoleClient> {
    client
        .send_cancellable_request(
            custom(mcp::events::STREAM, params),
            rmcp::service::PeerRequestOptions::no_options(),
        )
        .await
        .expect("stream request")
}

fn custom(method: &str, params: Value) -> ClientRequest {
    ClientRequest::CustomRequest(CustomRequest::new(method, Some(params)))
}

fn error_code(result: Result<ServerResult, ServiceError>) -> Option<i32> {
    match result {
        Err(ServiceError::McpError(error)) => Some(error.code.0),
        _ => None,
    }
}

async fn within<T>(future: impl Future<Output = Option<T>>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("it arrives in time")
        .expect("the sender is alive")
}

fn reply_push(body: &str) -> mcp::ChannelPush {
    mcp::ChannelPush {
        project: "widgets".to_owned(),
        comment: mcp::ChannelComment {
            comment_id: "c1".to_owned(),
            kind: mcp::ChannelKind::Reply,
            location: "src/lib.rs:2".to_owned(),
            body: body.to_owned(),
            at: time::OffsetDateTime::now_utc(),
        },
    }
}

#[tokio::test]
async fn an_events_stream_delivers_comments_and_counts_as_live_while_open() {
    let mut harness = start_events().await;
    let extensions = harness
        .client
        .peer_info()
        .expect("server info")
        .capabilities
        .extensions
        .clone()
        .expect("extensions");
    assert!(extensions.contains_key(mcp::events::EXTENSION));

    let stream = open_stream(
        &harness.client,
        json!({ "name": mcp::events::COMMENT_EVENT, "cursor": null }),
    )
    .await;
    let active = within(harness.seen.recv()).await;
    assert_eq!(active.method, "notifications/events/active");
    let params = active.params.clone().expect("params");
    assert_eq!(params["truncated"], false);
    assert_eq!(params["heartbeatMs"], 30000);
    assert!(params["cursor"].is_string(), "{params}");
    let subscription = active
        .extensions
        .get::<rmcp::model::NotificationMetaObject>()
        .and_then(rmcp::model::NotificationMetaObject::subscription_id);
    assert_eq!(subscription, Some(stream.id.clone()));
    assert!(matches!(
        within(harness.app.recv()).await,
        AppEvent::ChannelAcked
    ));

    let mut ids = Vec::new();
    for body in ["why 42?", "and why here?"] {
        harness.channel.send(reply_push(body));
        let event = within(harness.seen.recv()).await;
        assert_eq!(event.method, "notifications/events/event");
        let params = event.params.expect("params");
        assert_eq!(params["name"], mcp::events::COMMENT_EVENT);
        assert_eq!(
            params["data"],
            json!({
                "comment_id": "c1",
                "kind": "reply",
                "project": "widgets",
                "location": "src/lib.rs:2",
                "body": body,
            })
        );
        assert!(params["cursor"].is_string(), "{params}");
        ids.push(params["eventId"].clone());
    }
    assert_ne!(ids[0], ids[1], "two replies on one comment are two events");

    // the next heartbeat is 30 seconds away, so only the disconnect ends the stream
    harness.client.cancel().await.expect("client closes");
    assert!(matches!(
        within(harness.app.recv()).await,
        AppEvent::ChannelClosed
    ));
    assert_eq!(harness.channel.receiver_count(), 0);
}

#[tokio::test]
async fn a_quiet_events_stream_sends_heartbeats() {
    let mut harness = start_events().await;
    let _stream = open_stream(
        &harness.client,
        json!({ "name": mcp::events::COMMENT_EVENT, "heartbeatMs": 1 }),
    )
    .await;
    let active = next_params(&mut harness.seen).await;
    assert_eq!(active["heartbeatMs"], 1000);
    let heartbeat = within(harness.seen.recv()).await;
    assert_eq!(heartbeat.method, "notifications/events/heartbeat");
    assert_eq!(
        heartbeat.params.expect("params")["cursor"],
        active["cursor"]
    );
}

async fn next_params(seen: &mut mpsc::UnboundedReceiver<rmcp::model::CustomNotification>) -> Value {
    within(seen.recv()).await.params.expect("params")
}

#[tokio::test]
async fn a_stream_that_reconnects_with_its_cursor_gets_the_comments_it_missed() {
    let mut harness = start_events().await;
    let _stream = open_stream(
        &harness.client,
        json!({ "name": mcp::events::COMMENT_EVENT, "cursor": null }),
    )
    .await;
    next_params(&mut harness.seen).await;
    harness.channel.send(reply_push("seen live"));
    let cursor = next_params(&mut harness.seen).await["cursor"].clone();
    harness.client.cancel().await.expect("client closes");
    wait_for_subscribers(&harness.channel, 0).await;
    harness.channel.send(reply_push("written while away"));

    let (client, mut seen) = connect_events(harness.port).await;
    let _stream = open_stream(
        &client,
        json!({ "name": mcp::events::COMMENT_EVENT, "cursor": cursor, "maxAgeMs": 3_600_000 }),
    )
    .await;
    let active = next_params(&mut seen).await;
    assert_eq!(active["truncated"], false);
    assert_eq!(active["cursor"], cursor);
    let missed = next_params(&mut seen).await;
    assert_eq!(missed["data"]["body"], "written while away");
    harness.channel.send(reply_push("live again"));
    assert_eq!(next_params(&mut seen).await["data"]["body"], "live again");
}

#[tokio::test]
async fn a_stream_marks_the_comments_it_cannot_replay_as_truncated() {
    let harness = start_events().await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (client, mut seen) = connect_events(harness.port).await;
    let before_this_diffler = json!({
        "name": mcp::events::COMMENT_EVENT,
        "cursor": "0",
        "maxAgeMs": 1,
    });
    let _stream = open_stream(&client, before_this_diffler).await;
    assert_eq!(next_params(&mut seen).await["truncated"], true);
    client.cancel().await.expect("client closes");

    harness.channel.send(reply_push("kept"));
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    for (params, replayed) in [
        (json!({ "cursor": "0" }), Some("kept")),
        (json!({ "cursor": "0", "maxAgeMs": 1 }), None),
        (json!({ "cursor": "not a cursor" }), None),
    ] {
        let (client, mut seen) = connect_events(harness.port).await;
        let mut request = params.clone();
        request["name"] = json!(mcp::events::COMMENT_EVENT);
        let _stream = open_stream(&client, request).await;
        assert_eq!(next_params(&mut seen).await["truncated"], true, "{params}");
        if let Some(body) = replayed {
            assert_eq!(
                next_params(&mut seen).await["data"]["body"],
                body,
                "{params}"
            );
        }
        harness.channel.send(reply_push("live"));
        assert_eq!(
            next_params(&mut seen).await["data"]["body"],
            "live",
            "{params}"
        );
        client.cancel().await.expect("client closes");
    }
}

#[tokio::test]
async fn events_refuses_what_it_does_not_offer() {
    let mut harness = start_events().await;
    let listed = harness
        .client
        .send_request(custom(mcp::events::LIST, json!({})))
        .await
        .expect("events/list");
    let ServerResult::CustomResult(listed) = listed else {
        panic!("unexpected result {listed:?}");
    };
    assert_eq!(listed.0["events"][0]["name"], mcp::events::COMMENT_EVENT);
    assert_eq!(listed.0["events"][0]["delivery"], json!(["push"]));
    let schema = &listed.0["events"][0]["payloadSchema"];
    assert_eq!(
        schema["properties"]["kind"]["enum"],
        json!(["comment", "reply"])
    );

    for (params, code) in [
        (json!({ "name": "nope" }), -32023),
        (json!({}), -32602),
        (
            json!({ "name": mcp::events::COMMENT_EVENT, "arguments": { "file": "a" } }),
            -32602,
        ),
    ] {
        let refused = harness
            .client
            .send_request(custom(mcp::events::STREAM, params.clone()))
            .await;
        assert_eq!(error_code(refused), Some(code), "{params}");
    }

    let older = ClientConfig::default()
        .serve(StreamableHttpClientTransport::from_uri(format!(
            "http://127.0.0.1:{}/mcp",
            harness.port
        )))
        .await
        .expect("older client");
    let refused = older
        .send_request(custom(
            mcp::events::STREAM,
            json!({ "name": mcp::events::COMMENT_EVENT }),
        ))
        .await;
    assert_eq!(error_code(refused), Some(-32601));
    assert!(
        harness.app.try_recv().is_err(),
        "a refusal marks nothing live"
    );
}
