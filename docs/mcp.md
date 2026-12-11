# MCP tools

While the TUI is running, diffler serves an MCP server at `127.0.0.1:{port}/mcp`
(the live port is published to `.diffler/mcp.json`). An agent connects through it
to read your review and respond. The tools work while diffler is open.

## Live comments

Your agent can receive your comments the moment you write them and act on them right away. This works with agents that support MCP Events, and with Claude Code through its channels preview. While an agent is listening, your status bar shows `agent · live`.

Only the comments and replies you type in the TUI reach the agent this way. The agent's own comments, comments it drafts for you, and comments fetched from a forge stay out.

Without live comments, the agent reads your comments when you run `/df`, or waits for them with `wait_for_feedback`.

### MCP Events

[MCP Events](https://modelcontextprotocol.io/extensions/events/overview) is an official MCP extension that lets a server tell an agent when something happens. diffler sends a `review.comment` event for each comment you write.

OpenCode supports it. For other agents, check that the Events column of [MCP's support list](https://modelcontextprotocol.io/extensions/client-matrix) shows Push or a check mark.

1. Connect your agent straight to diffler, at `http://127.0.0.1:8417/mcp`. The first diffler you start listens there, so open your other repositories as tabs in it. This replaces the `npx diffler-mcp` entry if you have one. In OpenCode, it goes in `opencode.json`:

   ```json
   {
     "mcp": {
       "diffler": {
         "type": "remote",
         "url": "http://127.0.0.1:8417/mcp"
       }
     }
   }
   ```

2. Open diffler, then your agent. If the agent was already open, reconnect it to diffler (`/mcps` in OpenCode).

3. Ask your agent to act on your comments. In OpenCode, send this once and it remembers:

   > Create an automation in this session: whenever the diffler MCP server sends a review.comment event, do what the comment asks and answer it with reply_comment.

When it's ready, diffler's status bar shows `agent · live`. If the agent loses its connection, it gets the comments you wrote in the meantime once it reconnects.

### Claude Code

Claude Code receives your comments through its channels research preview. Start Claude with `--dangerously-load-development-channels plugin:diffler@diffler` when you use the plugin, or `server:diffler` when you added the MCP server yourself. Claude shows a warning screen for that flag on every start. `agent · live` shows once Claude answers your first comment.

## Projects

You can open several repositories as tabs in one diffler, and the agent reaches all of them through the same connection. Comments, feedback and the review list cover every open project, and each item names its `project` once more than one is open. A reply, a resolve, an edit or a delete goes to the project holding that comment. `get_diff`, `add_comment`, `mark_viewed` and `publish_walkthrough` take an optional `project`: the folder name `review_status` lists, or the project's path when two open projects share a name. Without it they act on the tab you are looking at.

## Read

- **review_status**: the review you have open: repo, branch, changed files with their viewed marks, comment counts, the feedback counter `wait_for_feedback` takes, and every walkthrough published in the repo (id, title, stop count, publish time), newest first. `corrupt_reviews` lists any review file that could not be read and was skipped, so the agent knows that review is missing. `projects` lists every project open as a tab.
- **get_diff**: unified diff of the working tree under review, optionally restricted to one file.
- **get_comments**: comments across every review (working tree, commits, ranges, PRs, walkthroughs), each with its anchor, diff context, thread, and source; filterable by status (open, replied, resolved). A comment whose source starts with `walkthrough-` is feedback on that walkthrough.
- **list_reviews**: every review you have (the working tree, individual commits, commit ranges, and walkthroughs) with comment counts, so the agent can tell where feedback came from.
- **get_pr**: a pull request's title, state, labels and description, and the comments and review summaries on the pull request as a whole, oldest first. It reads the forge fresh, and when the head moved, diffler moves its review of the pull request to the new head. Its line comments come from `get_comments`. Without a `number` it reads the pull request you have open, else the branch's own.
- **get_walkthrough**: the walkthrough its `id` names (from `review_status`), or the newest one when `id` is omitted, or null when none has been published. A walkthrough carries its title, author, stops, what was skipped, its `summary`, when it has one, and the full commit `rev` it is pinned to, or `null` for an older walkthrough. Each stop carries the id of the comment it is and its `notes`, extra remarks on other parts of its own region, each with its own id; those ids are what a revision passes back.

## Respond

- **add_comment**: write a new comment on a line or an inclusive line range
  of a file, in the review you're currently looking at, or in the one
  `review` names (the same forms `focus` takes). A pull request that has not
  loaded yet opens on your screen first. Anchored exactly the
  way a human's own comment is, so a rewrite marks it outdated the same way;
  a range's start and end both have to land in the diff, and in the same
  hunk. The body is trimmed and has to say something, capped like a stop's.
  Authored as the agent by default, so the human answers it in the thread;
  pass `as_human` to author it as the human's own instead, so it goes out
  untouched with their next submitted review. The body may hold a
  ```` ```suggestion ```` block with the text to replace the anchored lines.
- **delete_comment**: delete a comment, the agent's or the human's. Refused
  for one already posted to the forge, for a walkthrough stop or note
  (revise or drop those with `publish_walkthrough`), and for one someone
  other than the agent has replied to, since deleting a comment deletes its
  replies (edit the body instead). With `reply`, it deletes just that reply,
  refused once the forge has it.
- **edit_comment**: replace the body of a comment, keeping its author,
  status, replies, and anchor. Same refusals as
  `delete_comment` except the reply one, since editing never touches replies.
  With `reply`, it rewrites that reply instead, refused once the forge has it.
- **reply_comment**: answer a comment in place; you see the reply immediately.
  Pass `as_human` to draft it as yours: you send it with your next submitted
  review. `get_comments` lists each reply
  with its `index`, which `edit_comment` and `delete_comment` take as `reply`.
- **propose_resolve**: tell you a comment is dealt with, by marking it replied. Its optional note goes into the thread only when the agent has not replied there yet, so an answered comment keeps just the answer. Only you resolve it, in the TUI.
- **mark_viewed**: mark a file viewed in the review you're currently looking at.
- **open_project**: open another git repository or worktree as a tab in your diffler, by path. The agent should call it for every repository or worktree it changed beyond the one diffler started in. The tab opens behind the one you are looking at.
- **close_project**: close a project tab by its name or path once the agent is done with it. Your last tab stays open, and a tab where you are writing a comment stays until you finish.
- **focus**: take your diffler to a place, so the agent shows you where something is. It takes a comment or walkthrough `id`, or a `file` with an optional `line` and `line_end` and a `review` (`working`, `commit:<rev>`, `range:<oldest>..<newest>`, `pr:<number>`, `against:<rev>`). It switches to that project's tab, opens the review and puts the cursor on the place; any other file in the project, changed or not, opens in the file view at that line, and a line past its end is refused. `review: pr:<number>` with no `file` opens that pull request's page. A pull request that still has to load opens before the call returns. Refused while you are typing a comment or answering a dialog, or while the review on screen holds a comment you started and clicked away from. `q` takes you back.
- **report_activity**: say what the agent is doing right now, in a few words and optionally the file, in your status bar. Every other tool call also shows there; the indicator clears 45 seconds after the last call.
- **wait_for_feedback**: wait until you send feedback (a comment, a reply, or the send key), then return a new feedback counter and every open or replied comment. A comment on a walkthrough stop is a reply on that stop's own comment, so its id names the stop. This is how the agent waits for its turn. It answers within 55 seconds; the agent polls again to wait longer.
- **channel_ack**: the agent calls it once, the first time one of your comments reaches it as a channel event, and your status bar then shows `agent · live`.
- **publish_walkthrough**: publish the agent's reading order for a change: one stop per real decision, as few as the change needs. It becomes a review of its own, with its own comments and viewed and seen marks.
  - **What it describes:** whichever review you have open right now (the working tree, or a commit, range or PR diff), as `review_status` reports it. Revising a walkthrough while looking at its own diff keeps what it already described.
  - **New or revised:** pass `id` (from `review_status` or `get_walkthrough`) to revise that walkthrough in place; leave it out to publish a new one. On a revision, a stop or note that passes its own `id` back keeps its comment and thread; one left out is deleted.
  - **Stops and notes:** every stop becomes an agent comment you reply to in place. A stop opens its file's whole diff with the cursor on its span, and a stop with no anchor is a text stop: its text alone. A text stop refuses a note with no anchor of its own (`note_on_text_stop`); its text goes in its body. A stop's `notes` are extra remarks on other parts of the same region, each its own comment, anchored in the stop's own file.
  - **Anchors:** a stop's `anchor` may be left out for text that points at no code. Every anchor has to name a file the review can reach: one in its diff, or one still readable on disk.
  - **Summary:** `summary` is one short paragraph plus one diagram of the whole change's shape (a `mermaid` flowchart, a `mermaid` `sequenceDiagram`, or a `callstack` tree), never a list of the stops. It is capped like a stop's text and counts toward the walkthrough's total cap.
  - **Pinned:** every publish, a revision included, pins the walkthrough to the commit checked out at that moment, so its stops still show the code they describe after the branch moves on.
  - **Reply:** the walkthrough's `id`, the pinned `rev`, and what was checked. A refusal (an anchor naming nothing real, or nothing to fall back on) says what to fix, and nothing is stored until it is fixed.

## Prompt

- **review**: the check-and-respond loop as a client command (`/diffler:review`
  in Claude Code): read open comments, address them, reply, wait for the next
  round.
- **walkthrough**: publish a walkthrough of a change and answer the human's
  comments on it (`/diffler:walkthrough`), the same steps as the `dfa` skill.
- **critique**: review a change and leave comments on real problems
  (`/diffler:critique`), the same steps as the `dfr` skill. It never submits
  the review; only the human does that.

## Cross-repo discovery (proxy only)

The `diffler-mcp` stdio proxy serves these two tools. A human's diffler and an
agent's shell are often in different repos, so the proxy keeps a per-user
registry of every running instance and can retarget itself.

- **list_instances**: every running diffler this proxy can reach, across all
  repos.
- **use_instance**: point this proxy at one of them, by repo path (or a
  unique directory-name suffix) or port, for the rest of this session.
