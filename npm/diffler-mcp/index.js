#!/usr/bin/env node
// stdio↔HTTP MCP proxy bridging Claude Code to a running diffler TUI, lazily
// (re)connecting so it survives diffler quitting and restarting on a new port.

import { readFileSync, readdirSync, statSync, unlinkSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import {
  CallToolRequestSchema,
  ErrorCode,
  ListToolsRequestSchema,
  McpError,
} from "@modelcontextprotocol/sdk/types.js";

const DEFAULT_HOST = "127.0.0.1";
const ENDPOINT_FILE = join(".diffler", "mcp.json");
// A missing diffler is common (a human starts Claude before the TUI), so the
// background retry below stops at a ceiling until the agent acks a channel
// event: from then on it waits for pushes and calls nothing, so we retry on.
const RETRY_MS = Number(process.env.DIFFLER_MCP_RETRY_MS) || 3000;
const RETRY_MAX_MS = Number(process.env.DIFFLER_MCP_RETRY_MAX_MS) || 10 * 60 * 1000;
// Longer than a client's own request ceiling, so a hung diffler fails the
// call itself, with the diagnosis this proxy can give.
const CALL_DEADLINE_MS = Number(process.env.DIFFLER_MCP_CALL_DEADLINE_MS) || 110_000;
// Clients read the instructions once at initialize, so we hold the handshake
// this long for diffler's own and fall back to ours when it is missing.
const INSTRUCTIONS_WAIT_MS = 1500;
const FALLBACK_INSTRUCTIONS =
  "diffler code review: its tools appear once diffler runs in this repository. " +
  "A <channel> event from diffler is a comment the human wrote in it: answer it with reply_comment and call channel_ack once.";
// A hung diffler leaves the DELETE hanging, so we close the client after this long anyway.
const TERMINATE_WAIT_MS = 1000;

const PROXY_TOOLS = [
  {
    name: "list_instances",
    description: "List every running diffler instance this proxy can reach, across all repos.",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
  {
    name: "use_instance",
    description:
      "Point this proxy at one diffler instance, by repo path (or a unique directory-name suffix) or port.",
    inputSchema: {
      type: "object",
      properties: {
        repo: { type: "string" },
        port: { type: "number" },
      },
      additionalProperties: false,
    },
  },
];

function parseArgs(argv) {
  const opts = {};
  for (let i = 0; i < argv.length; i += 1) {
    const take = () => argv[(i += 1)];
    switch (argv[i]) {
      case "--url":
        opts.url = take();
        break;
      case "--host":
        opts.host = take();
        break;
      case "--port":
        opts.port = take();
        break;
      case "--repo":
        opts.repo = take();
        break;
      default:
        break;
    }
  }
  return opts;
}

// A process that no longer exists (ESRCH) is dead; anything else (alive, or
// EPERM because it's owned by someone else) counts as alive. A missing pid
// means an older TUI that predates this field, which we can't disprove.
function pidAlive(pid) {
  if (pid == null) {
    return true;
  }
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err.code !== "ESRCH";
  }
}

// We return null for a dead process too, so the caller falls through to the
// cross-repo registry.
function findLocalEndpoint(from) {
  let dir = resolve(from);
  for (;;) {
    try {
      const { port, pid } = JSON.parse(readFileSync(join(dir, ENDPOINT_FILE), "utf8"));
      if (typeof port === "number") {
        return pidAlive(pid) ? port : null;
      }
    } catch {
      // We treat an unreadable or malformed file as absent and keep walking up.
    }
    const parent = dirname(dir);
    if (parent === dir) {
      return null;
    }
    dir = parent;
  }
}

// Mirrors how the diffler binary resolves XDG_STATE_HOME, so both sides agree
// on where the per-user instance registry lives.
function registryDir() {
  const base = process.env.DIFFLER_STATE_DIR || process.env.XDG_STATE_HOME || join(homedir(), ".local", "state");
  return join(base, "diffler", "instances");
}

function liveRegistry() {
  let files;
  try {
    files = readdirSync(registryDir());
  } catch {
    return [];
  }
  const live = [];
  for (const file of files) {
    if (!file.endsWith(".json")) {
      continue;
    }
    const path = join(registryDir(), file);
    let entry;
    try {
      entry = JSON.parse(readFileSync(path, "utf8"));
    } catch {
      continue;
    }
    if (!pidAlive(entry.pid)) {
      try {
        unlinkSync(path);
      } catch {
        // another proxy already pruned it
      }
      continue;
    }
    entry.mtimeMs = statSync(path).mtimeMs;
    live.push(entry);
  }
  return live;
}

function describeInstances(instances) {
  return instances.map((i) => `${i.repo} (port ${i.port})`).join(", ");
}

// One diffler with several project tabs registers each project under the
// same url: one entry per url is one instance.
function distinctInstances(instances) {
  const byUrl = new Map();
  for (const instance of instances) {
    const seen = byUrl.get(instance.url);
    if (!seen || instance.mtimeMs > seen.mtimeMs) {
      byUrl.set(instance.url, instance);
    }
  }
  return [...byUrl.values()];
}

function matchInstances(instances, { repo, port }) {
  if (port != null) {
    return instances.filter((i) => i.port === Number(port));
  }
  if (!repo) {
    return [];
  }
  const exact = instances.filter((i) => i.repo === repo);
  if (exact.length) {
    return exact;
  }
  return instances.filter((i) => i.repo.endsWith(`/${repo}`) || i.repo.endsWith(`\\${repo}`));
}

function describeUrl(url) {
  const match = liveRegistry().find((i) => i.url === url);
  if (match) {
    return `${match.repo} (port ${match.port})`;
  }
  try {
    return `port ${new URL(url).port}`;
  } catch {
    return "diffler";
  }
}

class CallDeadline extends Error {}

// Dropping the `upstream` reference alone leaves the transport's
// AbortController and reconnection timer alive, so we close every client we
// abandon. We end its diffler session first, since every push resets that
// session's idle timer and keeps it open forever.
function closeQuietly(client) {
  if (!client) {
    return;
  }
  const terminated = client.transport?.terminateSession?.() ?? Promise.resolve();
  const waited = new Promise((resolve) => setTimeout(resolve, TERMINATE_WAIT_MS).unref());
  Promise.race([terminated, waited])
    .catch(() => {})
    .finally(() => client.close().catch(() => {}));
}

function withDeadline(client, fn, meta) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new CallDeadline(meta)), CALL_DEADLINE_MS);
  });
  return Promise.race([fn(client), timeout]).finally(() => clearTimeout(timer));
}

function toolError(text) {
  return { isError: true, content: [{ type: "text", text }] };
}

function deadlineError(meta) {
  const seconds = Math.round(CALL_DEADLINE_MS / 1000);
  return toolError(`${meta || "diffler"} did not answer within ${seconds}s. Call again to reconnect.`);
}

// The SDK raises these two itself when diffler never answered.
const LOCAL_ERRORS = new Set([ErrorCode.ConnectionClosed, ErrorCode.RequestTimeout]);

function isRefusal(err) {
  return err instanceof McpError && !LOCAL_ERRORS.has(err.code);
}

// diffler answered and refused the call, so we pass its own reason on as is.
function refusedError(err) {
  return toolError(err.message.replace(/^MCP error -?\d+: /, ""));
}

function unreachableError(err) {
  const instances = liveRegistry();
  const extra = instances.length
    ? ` Other diffler instances running: ${describeInstances(instances)}.`
    : "";
  return toolError(`diffler isn't reachable. Is it running in this repo? (${err.message ?? err})${extra}`);
}

let overrideUrl = null;

// `ambiguous` means we picked the newest of several instances with nobody
// choosing, so `forwardCall` tells the agent once per bind.
function resolveUrl(opts) {
  if (overrideUrl) {
    return { url: overrideUrl, ambiguous: false };
  }
  const env = process.env;
  const explicit = opts.url || env.DIFFLER_MCP_URL;
  if (explicit) {
    return { url: explicit, ambiguous: false };
  }
  const host = opts.host || env.DIFFLER_MCP_HOST || DEFAULT_HOST;
  const explicitPort = opts.port || env.DIFFLER_MCP_PORT;
  if (explicitPort) {
    return { url: `http://${host}:${explicitPort}/mcp`, ambiguous: false };
  }
  const local = findLocalEndpoint(opts.repo || process.cwd());
  if (local !== null) {
    return { url: `http://${host}:${local}/mcp`, ambiguous: false };
  }
  const instances = distinctInstances(liveRegistry());
  if (instances.length === 1) {
    return { url: instances[0].url, ambiguous: false };
  }
  if (instances.length > 1) {
    const newest = instances.reduce((a, b) => (b.mtimeMs > a.mtimeMs ? b : a));
    process.stderr.write(
      `diffler-mcp: several diffler instances are running (${describeInstances(instances)}); binding the most recently started, ${newest.repo} (port ${newest.port}). Call use_instance to switch.\n`,
    );
    return { url: newest.url, ambiguous: true };
  }
  throw new Error(
    `no diffler is running in ${resolve(opts.repo || process.cwd())} or any parent (no ${ENDPOINT_FILE})`,
  );
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  let server = null;
  let upstream = null;
  let upstreamMeta = null;
  let connecting = null;
  let retryActive = false;
  let pendingBindNotice = null;
  let channelAcked = false;

  const connect = async () => {
    const { url, ambiguous } = resolveUrl(opts);
    const client = new Client({ name: "diffler-mcp-proxy", version: "0.1.0" });
    client.fallbackNotificationHandler = async (notification) => {
      server?.notification(notification).catch(() => {});
    };
    await client.connect(new StreamableHTTPClientTransport(new URL(url)));
    // A registered pid can be alive while its MCP server is not (mid-restart,
    // a crashed listener), so we make one round trip before caching.
    try {
      await client.listTools();
    } catch (err) {
      closeQuietly(client);
      throw err;
    }
    // We cache synchronously after the await so a later close can't race ahead of it.
    upstream = client;
    upstreamMeta = describeUrl(url);
    pendingBindNotice = ambiguous
      ? `Bound to ${upstreamMeta} because several diffler instances are running; call use_instance to switch.`
      : null;
    // A restarted diffler is a new session, so we replay the agent's ack to it.
    if (channelAcked) {
      client.callTool({ name: "channel_ack", arguments: {} }).catch(() => {});
    }
    // Pushes only reach a connected proxy, so we reconnect on our own when
    // diffler goes away, and close the old client so only one client forwards them.
    const drop = () => {
      if (upstream === client) {
        upstream = null;
        closeQuietly(client);
        startRetryingUpstream();
      }
    };
    client.onclose = drop;
    client.onerror = drop;
    server?.sendToolListChanged?.().catch(() => {});
    return client;
  };

  const ensureUpstream = () => {
    if (upstream) {
      return Promise.resolve(upstream);
    }
    if (!connecting) {
      connecting = connect().finally(() => {
        connecting = null;
      });
    }
    return connecting;
  };

  // Another call may have replaced the upstream meanwhile, and that one stays.
  const dropUpstream = (client) => {
    closeQuietly(client);
    if (upstream === client) {
      upstream = null;
    }
  };

  // A missed deadline drops the upstream and fails at once, so a hung diffler
  // costs one wait. We pass a refusal on as is, since diffler answered it;
  // any other failure gets one reconnect and retry.
  const withUpstream = async (fn) => {
    let client;
    const attempt = async () => {
      client = await ensureUpstream();
      const meta = upstreamMeta;
      try {
        return await withDeadline(client, fn, meta);
      } catch (err) {
        if (err instanceof CallDeadline) {
          dropUpstream(client);
        }
        throw err;
      }
    };
    try {
      return await attempt();
    } catch (err) {
      if (err instanceof CallDeadline || isRefusal(err)) {
        throw err;
      }
      dropUpstream(client);
      return await attempt();
    }
  };

  // A human may start Claude before diffler, so we keep retrying after an
  // empty `tools/list` and announce the tools once diffler appears.
  const startRetryingUpstream = () => {
    if (retryActive) {
      return;
    }
    retryActive = true;
    const deadline = Date.now() + RETRY_MAX_MS;
    const attempt = async () => {
      try {
        await ensureUpstream();
        retryActive = false;
        server?.sendToolListChanged?.().catch(() => {});
        return;
      } catch {
        // still unreachable
      }
      if (Date.now() >= deadline && !channelAcked) {
        retryActive = false;
        return;
      }
      setTimeout(attempt, RETRY_MS);
    };
    setTimeout(attempt, RETRY_MS);
  };

  const forwardCall = async (params) => {
    try {
      const result = await withUpstream((client) => client.callTool(params));
      if (params.name === "channel_ack" && !result.isError) {
        channelAcked = true;
      }
      if (!pendingBindNotice) {
        return result;
      }
      const notice = pendingBindNotice;
      pendingBindNotice = null;
      return { ...result, content: [...(result.content ?? []), { type: "text", text: notice }] };
    } catch (err) {
      if (err instanceof CallDeadline) {
        return deadlineError(err.message);
      }
      return isRefusal(err) ? refusedError(err) : unreachableError(err);
    }
  };

  const currentUrl = () => {
    try {
      return resolveUrl(opts).url;
    } catch {
      return null;
    }
  };

  const handleListInstances = () => {
    const here = currentUrl();
    const instances = liveRegistry().map((i) => ({
      repo: i.repo,
      port: i.port,
      pid: i.pid,
      current: i.url === here,
    }));
    return { content: [{ type: "text", text: JSON.stringify({ instances }) }] };
  };

  const handleUseInstance = async (args) => {
    const instances = liveRegistry();
    const matches = matchInstances(instances, args);
    if (matches.length === 0) {
      return toolError(
        `no running instance matches ${JSON.stringify(args)}. Choices: ${describeInstances(instances) || "none running"}.`,
      );
    }
    if (distinctInstances(matches).length > 1) {
      return toolError(
        `${JSON.stringify(args)} matches more than one instance: ${describeInstances(matches)}. Be more specific.`,
      );
    }
    const target = matches[0];
    const previousOverride = overrideUrl;
    overrideUrl = target.url;
    closeQuietly(upstream);
    upstream = null;
    try {
      await ensureUpstream();
    } catch (err) {
      overrideUrl = previousOverride;
      return toolError(`could not connect to ${target.repo} (port ${target.port}): ${err.message ?? err}`);
    }
    server.sendToolListChanged?.().catch(() => {});
    return {
      content: [
        { type: "text", text: JSON.stringify({ ok: true, repo: target.repo, port: target.port }) },
      ],
    };
  };

  const firstConnect = ensureUpstream();
  const instructions = await Promise.race([
    firstConnect.then((client) => client.getInstructions()).catch(() => undefined),
    new Promise((resolve) => setTimeout(resolve, INSTRUCTIONS_WAIT_MS)),
  ]);
  server = new Server(
    { name: "diffler", version: "0.1.0" },
    {
      capabilities: { tools: {}, experimental: { "claude/channel": {} } },
      instructions: instructions ?? FALLBACK_INSTRUCTIONS,
    },
  );

  server.setRequestHandler(ListToolsRequestSchema, async () => {
    let upstreamTools = [];
    try {
      upstreamTools = (await withUpstream((client) => client.listTools())).tools ?? [];
    } catch {
      upstreamTools = [];
      startRetryingUpstream();
    }
    return { tools: [...PROXY_TOOLS, ...upstreamTools] };
  });
  server.setRequestHandler(CallToolRequestSchema, async (request) => {
    if (request.params.name === "list_instances") {
      return handleListInstances();
    }
    if (request.params.name === "use_instance") {
      return handleUseInstance(request.params.arguments ?? {});
    }
    return forwardCall(request.params);
  });

  await server.connect(new StdioServerTransport());
  // stdout is the MCP channel, so we write the startup diagnosis to stderr and
  // stay up to reconnect when diffler starts.
  void firstConnect.catch((err) => {
    process.stderr.write(`diffler-mcp: ${err.message ?? err}\n`);
  });
}

main().catch((err) => {
  process.stderr.write(`diffler-mcp: ${err.stack ?? err}\n`);
  process.exit(1);
});
