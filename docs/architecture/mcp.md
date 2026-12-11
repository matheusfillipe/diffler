# MCP server

Tools: `review_status`, `get_diff`,
`get_comments`, `list_reviews`, `reply_comment`, `propose_resolve`,
`mark_viewed`, `add_comment`, `delete_comment`, `edit_comment`,
`report_activity`, `wait_for_feedback`, `channel_ack`, `publish_walkthrough`,
`get_walkthrough`, `get_pr`, `open_project`, `close_project`, `focus`. `add_comment`
writes a new comment on a line or an inclusive line range of the review the
human is currently looking at, or of the one its `review` names, anchored exactly the way a human's own
comment is; authored as the agent by default, or as the human when
`as_human` is set, so it goes out untouched with their next submitted
review. A line outside the diff is refused unless `outside_diff` is set,
because the human reads the diff; with it, the comment anchors to the file's
own line (the working-tree review only) and waits in the human's
comment list. `delete_comment` and
`edit_comment` take back or rewrite any local comment, the human's
included (so the agent can redraft what the human asked it to), keeping
its author, so a comment that has drifted or turned out wrong need not sit
answered by another comment stacked on top; both refuse one already on the
forge (`comment.remote_id` set), since the next sync puts the forge's text
back, and a walkthrough stop or note (`comment.anchor_ref` set), since
those two live and die with
`publish_walkthrough`, which already tracks their ids and threads across a
revision. `delete_comment` also refuses one someone else has replied to,
since a reply lives inside its comment and would otherwise disappear with
it unseen; `edit_comment` never touches replies, so it carries no such
refusal.
`focus` (`app/diff/focus.rs`) moves the human's view: to a comment or a
walkthrough by id, found in whichever review source holds it, or to a file
and line range in a named review (`working`, `commit:<rev>`,
`range:<oldest>..<newest>`, `pr:<n>`, `against:<rev>`, or a stored source
key), else the review on screen when it holds the file, else the working
tree, else the file view. It runs the same opens and seats the keys do
(`open_commit_diff`, `open_pr_review_for`, `open_walkthrough`,
`focus_comment`, `reveal_line`), popping the stack back to its root first
so repeated jumps never pile screens up, and a line no hunk shows opens the
file view there. The workspace routes an id to the tab owning it and brings
that tab to the front. It refuses while a composer or a dialog is open, in
the tab in front or the target one, since a jump would hide the draft, and
while the open view holds a parked draft it would have to replace, since
popping that view drops the draft. A PR the session does not know yet is
fetched by number (`App::pr_lookups`), so one opened after the open list
loaded is found all the same. While that fetch or the head fetch runs, the
focus waits in `App::pending_focus`, the one slot it waits in (it takes back
the `pending_walkthrough_open` a walkthrough about a PR sets), and the agent's
call waits in `App::parked_calls` with any `add_comment` whose `review` names
that PR; both carry on once the PR loads, and a failed fetch answers the
parked calls with its reason.
`report_activity` names the agent's own focus (and the file it's about, if
any) for the status bar's live indicator; every other tool call already
counts as activity on its own, mapped to a plain phrase (`app/mcp.rs`'s
`record_mcp_activity`) so a call that carries no report never reads as
idle, and `wait_for_feedback` sends `AppEvent::McpWaiting` with its poll's
deadline before it blocks, since the poll sends no request until the human
answers. The indicator drops `AGENT_ACTIVITY_TTL_TICKS` (45s) after the last
call, or after a poll's deadline, which can outlast that ttl; it lives in
memory only, shows whichever MCP session reported most recently, and takes
only the status bar's leftover width, so the viewed count and a message
always win.
Comments are tagged with their source. Agent triggering is the
`wait_for_feedback` long-poll, or a channel push where the client takes
one (below); the human's "send" key unblocks the poll. `propose_resolve` only marks a comment Replied, and
writes nothing into the thread: the prompt has agents reply then flag, so a
note there would restate the answer. Its note lands only when the agent has
not replied to that comment. Only the human resolves it, in the TUI.
A walkthrough stop is a comment in its own source's session, so a remark
on one arrives through `wait_for_feedback` (which reads across every
source) as a reply on that comment, tagged with a `source` of
`walkthrough-<id>`, and its comment id names the stop; a stop's `notes`
are extra remarks on other parts of its own region, each its own titleless
comment. `publish_walkthrough` takes an optional
top-level `id`: passed, it revises that walkthrough's own source in place;
omitted, it creates a fresh source with a random id. It also
takes an optional `id` per stop and per note to keep that comment and its
thread across a revision, and its response reports the `rev` the
walkthrough is now pinned to. `get_walkthrough` takes an optional `id` (the
newest walkthrough on disk when omitted) and returns every id, notes and
`rev` included, to pass back. `review_status` carries a `walkthroughs` list (id,
title, stop count, publish time), read from every walkthrough source on
disk, newest first, empty when none, so a fresh
agent knows which ones exist, and whether one already covers this change,
before it reads anything else. The TUI also
registers itself under a per-user registry (`$XDG_STATE_HOME/diffler/instances`),
so the `diffler-mcp` stdio proxy's own `list_instances`/`use_instance` tools
can find and target a diffler running in a different repo than the agent's
shell.

## Channel push

Claude Code reads a server notification `notifications/claude/channel` as a
channel event that starts an agent turn, when the server declares the
experimental `claude/channel` capability and Claude runs with channels
enabled. Both the HTTP server and the stdio proxy declare it; the proxy
forwards every notification diffler sends.

- **What we push:** a new comment or reply the human writes in the
  composer or the file view's input on a local thread (its root has no
  `remote_id`), as a header (`reply on src/lib.rs:12 [project]`) and the
  text, with `comment_id`, `kind` and `project` in `meta`.
  `App::apply_comment` queues it in `App::pending_channel`; the workspace
  drains every tab's queue after each event, tags each push with its tab's
  project and sends it into the comment feed that `spawn_mcp` hands to every
  session. Each session forwards it from `on_initialized` until rmcp drops
  the session's handler.
- **The ack:** the agent calls `channel_ack` once, the first time a push
  reaches it, which sends `AppEvent::ChannelAcked`; once that session closes
  it sends `AppEvent::ChannelClosed`. The workspace counts the open acked
  sessions, and every tab's status bar shows `agent · live` while that count
  is above zero and no other activity shows. The ack is our only sign that a
  push arrived, since Claude Code drops a channel event silently while
  channels are off.
- **The proxy:** it replays `channel_ack` to a restarted diffler and, once
  the agent has acked, retries a missing diffler indefinitely. It terminates
  its diffler session (HTTP `DELETE`) whenever it drops a client, since every
  push resets that session's idle timer.

## MCP Events

`mcp/events.rs` serves the same comments to clients that speak the
`io.modelcontextprotocol/events` extension, as one push-only event type,
`review.comment`. Only clients on protocol revision 2026-07-28 or later get
it, because rmcp sends their notifications on the response of the request
they belong to; an older client gets `method not found`. The stdio proxy
speaks an older revision, so these clients connect straight to diffler's
HTTP port.

- **The stream:** `events/stream` stays open and sends `active`, then one
  `event` per comment from the comment feed above, and a `heartbeat` after each
  quiet interval. The client suggests that interval and we keep it between
  1 and 30 seconds.
- **Replay:** a cursor is the time of the last comment the client got. We
  keep the last 256 comments in memory, so a client that reconnects with its
  cursor gets the ones it missed first. A cursor from before this diffler
  started, or older than what we keep, gets `truncated: true`.
- **Live:** an open stream counts as a live session, so it needs no
  `channel_ack`.
