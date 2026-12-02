# MCP server through a real PTY plus a streamable-HTTP client (official
# `mcp` python SDK): tool calls round-trip through the running TUI.
import asyncio
import http.client
import json
import re
import socket
import threading
import urllib.request

from mcp import ClientSession

try:
    from mcp.client.streamable_http import streamable_http_client
except ImportError:
    from mcp.client.streamable_http import (
        streamablehttp_client as streamable_http_client,
    )


def free_port():
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    return port


def _attr(obj, *names):
    """First attribute that exists: the SDK renamed its camelCase fields."""
    for name in names:
        value = getattr(obj, name, None)
        if value is not None:
            return value
    return None


async def _call_tool(url, name, arguments):
    # the SDK yields (read, write) or (read, write, get_session_id) by version
    async with streamable_http_client(url) as streams:
        read, write = streams[0], streams[1]
        async with ClientSession(read, write) as session:
            await session.initialize()
            result = await session.call_tool(name, arguments)
            errored = _attr(result, "is_error", "isError")
            assert not errored, f"tool {name} errored: {result.content}"
            structured = _attr(result, "structured_content", "structuredContent")
            if structured is not None:
                return structured
            return json.loads(result.content[0].text)


def call_tool(tui, url, name, arguments=None):
    """Round-trip a tool call on a worker thread while this one keeps
    draining the PTY. A terminal nobody reads fills after about a kilobyte on
    macOS and blocks the very loop that answers the call."""
    outcome = {}

    def run():
        try:
            outcome["value"] = asyncio.run(_call_tool(url, name, arguments or {}))
        except BaseException as error:  # re-raised on the calling thread
            outcome["error"] = error

    worker = threading.Thread(target=run)
    worker.start()
    while worker.is_alive():
        tui._feed(timeout=0.1)
    worker.join()
    if "error" in outcome:
        raise outcome["error"]
    return outcome["value"]


def mcp_url(tui):
    """Parse the bound MCP port from the status bar. The requested port can
    be lost to a race (the server falls back to an ephemeral one), so the
    screen is the source of truth."""
    tui.wait_for("mcp :")
    match = re.search(r"mcp :(\d+)", tui.text())
    assert match, f"no mcp port on screen:\n{tui.dump()}"
    return f"http://127.0.0.1:{match.group(1)}/mcp"


def test_review_status_and_get_comments_round_trip(spawn, repo):
    tui = spawn("--port", str(free_port()))
    url = mcp_url(tui)

    status = call_tool(tui, url, "review_status")
    assert status["repo"] == repo.name
    assert status["branch"] == "main"
    paths = {entry["path"] for entry in status["files_changed"]}
    assert "app.txt" in paths
    assert "notes.txt" in paths

    # comment through the TUI, read it back over MCP
    tui.send("jjj")
    tui.send("\r")
    tui.wait_for(" DIFF ")
    # the diff pane opens focused on the hunk header; reach +beta2 (line 2)
    tui.send("jjjj")
    tui.send("c")
    tui.wait_for("comment on app.txt:2")
    tui.send("ship it")
    tui.send("\r")
    tui.wait_for("▌ reviewer")

    comments = call_tool(tui, url, "get_comments")["comments"]
    assert [c["body"] for c in comments] == ["ship it"]
    assert comments[0]["file"] == "app.txt"
    assert comments[0]["line"] == 2
    assert comments[0]["status"] == "open"


def test_report_activity_shows_in_the_status_bar_and_expires(spawn, repo):
    # a short TTL so the test doesn't sleep out the real 45s default
    tui = spawn(
        "--port",
        str(free_port()),
        env_extra={"DIFFLER_ACTIVITY_TTL_MS": "1200"},
    )
    url = mcp_url(tui)

    call_tool(
        tui,
        url,
        "report_activity",
        {"focus": "writing the walkthrough", "file": "app.txt"},
    )
    tui.wait_for("agent · writing the walkthrough · app.txt")
    tui.wait_gone("agent · writing the walkthrough", timeout=5)


def test_endpoint_file_publishes_the_bound_port(spawn, repo):
    tui = spawn("--port", str(free_port()))
    url = mcp_url(tui)
    port = int(re.search(r":(\d+)/mcp", url).group(1))
    # the stdio proxy discovers the live port from this file
    endpoint = json.loads((repo / ".diffler" / "mcp.json").read_text())
    assert endpoint["port"] == port
    assert endpoint["url"] == url


def _post(url, headers, message):
    request = urllib.request.Request(
        url, data=json.dumps(message).encode(), headers=headers, method="POST"
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        return response.headers.get("mcp-session-id"), response.read().decode()


def _channel_session(url):
    """A raw streamable-HTTP session: the SDK's typed notifications reject the
    custom channel method, so we read the standalone stream ourselves."""
    headers = {
        "accept": "application/json, text/event-stream",
        "content-type": "application/json",
        "mcp-protocol-version": "2025-06-18",
    }
    session, body = _post(
        url,
        headers,
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "e2e", "version": "0"},
            },
        },
    )
    assert "claude/channel" in body, body
    headers["mcp-session-id"] = session
    _post(url, headers, {"jsonrpc": "2.0", "method": "notifications/initialized"})
    return headers


def test_a_comment_the_human_writes_is_pushed_as_a_channel_event(spawn, repo):
    tui = spawn("--port", str(free_port()))
    url = mcp_url(tui)
    opened = threading.Event()
    outcome = {}

    def listen():
        try:
            headers = _channel_session(url)
            headers["accept"] = "text/event-stream"
            request = urllib.request.Request(url, headers=headers, method="GET")
            with urllib.request.urlopen(request, timeout=20) as stream:
                opened.set()
                for raw in stream:
                    line = raw.decode()
                    if line.startswith("data:") and "notifications/claude/channel" in line:
                        outcome["value"] = json.loads(line[len("data:") :])
                        return
        except (OSError, ValueError, AssertionError, http.client.HTTPException) as error:
            outcome["error"] = error
            opened.set()

    worker = threading.Thread(target=listen)
    worker.start()
    while not opened.is_set() and worker.is_alive():
        tui._feed(timeout=0.1)

    tui.send("jjj")
    tui.send("\r")
    tui.wait_for(" DIFF ")
    tui.send("jjjj")
    tui.send("c")
    tui.wait_for("comment on app.txt:2")
    tui.send("ship it")
    tui.send("\r")
    tui.wait_for("▌ reviewer")

    while worker.is_alive():
        tui._feed(timeout=0.1)
    worker.join()
    if "error" in outcome:
        raise outcome["error"]
    params = outcome["value"]["params"]
    assert params["content"] == f"comment on app.txt:2 [{repo.name}]\nship it"
    assert params["meta"]["kind"] == "comment"
    assert params["meta"]["project"] == repo.name
