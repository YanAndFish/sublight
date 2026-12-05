#!/usr/bin/env node
// A scripted ACP agent that replays the wire sequences OpenCode 2.4.2 was recorded sending (see
// docs/fork/opencode-acp.md), for exercising the local agent session without a model. Each prompt
// runs one turn: the received `mcpServers` echoed once per session, a message streamed in chunks,
// a shell call (announced without its command), a read (announced without its path), an edit
// whose diff only arrives on completion, a write that never carries a diff, a closing message,
// then the session's settings announced in a `config_option_update`, and `end_turn`. A follow-up
// steered into the turn is answered with a `Steered: <text>` message at the next step. Each session
// keeps its own settings, which `session/set_config_option` changes the way OpenCode does.
//
// Usage: node local_fake_agent.mjs [--delay-ms N] [--resume | --refuse-resume | --sessions PATH]
//          [--crash-after N] [--auth-required] [--ignore-cancel] [--wind-down-ms N]
//          [--ask-on-cancel wait|nowait] [--ask-permission [--concurrent-asks]] [--log PATH]
//          [--echo-model] [--switch-model VALUE] [--no-model-option] [--refuse-config]
//          [--no-http-mcp] [--no-steering] [--spawn-child ID] [--child-meta ID]
//          [--no-close] [--ignore-close]
//
//   --delay-ms N      pause N ms between steps (default 0); a cancel cuts the pause short
//   --resume          advertise and accept `session/resume` of any session
//   --refuse-resume   advertise `session/resume` but refuse it the way OpenCode refuses a session
//                     it does not have
//   --sessions PATH   keep sessions in PATH across runs, as {sessionId: {cwd, updatedAt}}: list
//                     them through `session/list` and reopen only those through `session/resume`.
//                     Every turn that ends updates its session's `updatedAt`. A session's model
//                     is kept with it, and a resumed session reopens with it.
//                     A resumed session's first turn opens with `Resumed <sessionId>`.
//   --crash-after N   exit with status 3 right after the Nth `session/update`
//   --auth-required   fail `session/new` with ACP's auth-required error
//   --ignore-cancel   keep running a turn after `session/cancel`
//   --wind-down-ms N  after `session/cancel`, report the running tool call failed and send a
//                     `Stopping.` message, N ms apart, before answering `cancelled`, as OpenCode
//                     reports the call it aborted
//   --ask-on-cancel W after `session/cancel`, ask permission to run `echo cleanup` (call_6) before
//                     answering `cancelled`: with `wait` once it is answered, with `nowait` at once
//   --ask-permission  ask before the shell and edit calls; a rejected call is reported failed and
//                     not run. Each answer is echoed as `permission <toolCallId>: <optionId>`.
//   --concurrent-asks with --ask-permission, a second command (`echo second`, call_5) asks while
//                     the shell call's request is still waiting
//   --log PATH        append every message received and sent to PATH, one JSON line each:
//                     {"dir": "in" | "out", "msg": ...}
//   --echo-model      open each turn with a `model: <value>` message naming the session's model
//   --switch-model V  at the start of each turn, switch the session's model to V on its own and
//                     announce it in a `config_option_update`
//   --no-model-option offer no setting of category `model`
//   --refuse-config   refuse every `session/set_config_option` the way OpenCode refuses a value
//                     it does not have
//   --no-http-mcp     announce that it takes no HTTP MCP servers
//   --no-steering     announce no steering, so a follow-up sent mid-turn waits for the turn to end
//   --spawn-child ID  announce a completed `subagent` tool call returning `rawOutput.metadata.sessionID`
//   --child-meta ID   announce a child update carrying `_meta."opencode/child-session".id`
//   --no-close        omit `close` from `sessionCapabilities`
//   --ignore-close    never answer `session/close`
//   --unsolicited-after-ms N   N ms after the first prompt ends, emit unsolicited thought and
//                     message chunks with no owning `session/prompt`
//   --unsolicited-stream-ms N  with --unsolicited-after-ms, keep emitting unsolicited chunks every
//                     N ms until `session/cancel` stops the unsolicited run
import { createInterface } from "node:readline";
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const args = process.argv.slice(2);
const flag = (name) => args.includes(name);
const numberFlag = (name) => {
  const index = args.indexOf(name);
  return index === -1 ? null : Number(args[index + 1]);
};
const delayMs = numberFlag("--delay-ms") ?? 0;
const crashAfter = numberFlag("--crash-after");
const acceptResume = flag("--resume");
const refuseResume = flag("--refuse-resume");
const authRequired = flag("--auth-required");
const ignoreCancel = flag("--ignore-cancel");
const windDownMs = numberFlag("--wind-down-ms");
const askPermission = flag("--ask-permission");
const concurrentAsks = flag("--concurrent-asks");
const valueFlag = (name) => {
  const index = args.indexOf(name);
  return index === -1 ? null : args[index + 1];
};
const askOnCancel = valueFlag("--ask-on-cancel");
const logPath = valueFlag("--log");
const sessionsPath = valueFlag("--sessions");
const echoModel = flag("--echo-model");
const switchModel = valueFlag("--switch-model");
const noModelOption = flag("--no-model-option");
const refuseConfig = flag("--refuse-config");
const httpMcp = !flag("--no-http-mcp");
const steering = !flag("--no-steering");
const spawnChild = valueFlag("--spawn-child");
const childMeta = valueFlag("--child-meta");
const supportsClose = !flag("--no-close");
const ignoreClose = flag("--ignore-close");
const unsolicitedAfterMs = numberFlag("--unsolicited-after-ms");
const unsolicitedStreamMs = numberFlag("--unsolicited-stream-ms");

const readSessions = () => (existsSync(sessionsPath) ? JSON.parse(readFileSync(sessionsPath, "utf8")) : {});
const writeSessions = (sessions) => writeFileSync(sessionsPath, JSON.stringify(sessions));
let lastUpdate = 0;

// Records that the current session was updated, at a time no earlier update had.
function touchSession() {
  if (sessionsPath === null) return;
  lastUpdate = Math.max(Date.now(), lastUpdate + 1);
  const sessions = readSessions();
  sessions[session.id] = {
    cwd: session.cwd,
    updatedAt: new Date(lastUpdate).toISOString(),
    model: modelOption()?.currentValue,
  };
  writeSessions(sessions);
}

// Keeps the session's model with it, as OpenCode does even before a prompt; the session is not
// marked updated.
function saveModel() {
  if (sessionsPath === null) return;
  const sessions = readSessions();
  if (sessions[session.id]) {
    sessions[session.id].model = modelOption()?.currentValue;
    writeSessions(sessions);
  }
}

const modelOption = () => session.options.find((option) => option.category === "model");

function log(dir, msg) {
  if (logPath !== null) appendFileSync(logPath, `${JSON.stringify({ dir, msg })}\n`);
}

const AUTH_REQUIRED = -32000;
const INVALID_PARAMS = -32602;
const METHOD_NOT_FOUND = -32601;

const CONFIG_OPTIONS = [
  {
    id: "model", name: "Model", category: "model", type: "select", currentValue: "provider/model-a",
    options: [
      { value: "provider/model-a", name: "provider/Model A" },
      { value: "provider/model-b", name: "provider/Model B" },
    ],
  },
  {
    id: "effort", name: "Effort", description: "Available effort levels for this model",
    category: "thought_level", type: "select", currentValue: "default",
    options: [
      { value: "minimal", name: "Minimal" },
      { value: "low", name: "Low" },
      { value: "medium", name: "Medium" },
    ],
  },
  {
    id: "mode", name: "Session Mode", category: "mode", type: "select", currentValue: "build",
    options: [
      { value: "build", name: "Build", description: "The default agent. Executes tools based on configured permissions." },
      { value: "plan", name: "Plan", description: "Read-only agent for exploring the codebase and planning work before implementation." },
    ],
  },
];

// The settings a new session opens with.
function initialOptions() {
  const options = structuredClone(CONFIG_OPTIONS);
  return noModelOption ? options.filter((option) => option.category !== "model") : options;
}

// Changes a setting the way OpenCode answers `session/set_config_option`.
function setOption(configId, value) {
  const option = session.options.find((candidate) => candidate.id === configId);
  if (!option) throw { code: INVALID_PARAMS, message: `Invalid params: unknown config option: ${configId}` };
  if (refuseConfig || !option.options.some((choice) => choice.value === value)) {
    throw { code: INVALID_PARAMS, message: `Invalid params: model not found: ${value}` };
  }
  option.currentValue = value;
  saveModel();
  return { configOptions: session.options };
}

const PERMISSION_OPTIONS = [
  { optionId: "once", kind: "allow_once", name: "Allow once" },
  { optionId: "always", kind: "allow_always", name: "Always allow" },
  { optionId: "reject", kind: "reject_once", name: "Reject" },
];

let nextRequestId = 0;
const pending = new Map();
let nextSession = 1;
let session = null;
let turn = null;
let unsolicited = null;
let unsolicitedScheduled = false;
let updatesSent = 0;
let steersAnswered = 0;
// Set once `--crash-after` is reached: nothing more goes out while the process exits.
let crashing = false;

const CANCELLED = Symbol("cancelled");

function send(message, onWritten) {
  if (crashing) return;
  const framed = { jsonrpc: "2.0", ...message };
  log("out", framed);
  process.stdout.write(`${JSON.stringify(framed)}\n`, onWritten);
}

function request(method, params) {
  const id = nextRequestId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    send({ id, method, params });
  });
}

function update(update) {
  if (turn !== null && update.sessionUpdate === "tool_call_update") {
    turn.running = update.status === "in_progress" ? update.toolCallId : null;
  }
  updatesSent += 1;
  const crash = crashAfter !== null && updatesSent >= crashAfter;
  send({ method: "session/update", params: { sessionId: session.id, update } }, crash ? () => {
    process.stderr.write("fake agent crashing on purpose\n");
    process.exit(3);
  } : undefined);
  crashing ||= crash;
}

function message(messageId, text) {
  update({ sessionUpdate: "agent_message_chunk", messageId, content: { type: "text", text } });
}

function thought(messageId, text) {
  update({ sessionUpdate: "agent_thought_chunk", messageId, content: { type: "text", text } });
}

function scheduleUnsolicited() {
  if (unsolicitedAfterMs === null || unsolicitedScheduled) return;
  unsolicitedScheduled = true;
  setTimeout(async () => {
    if (session === null) return;
    unsolicited = { cancelled: false, wake: () => {} };
    try {
      thought("unsolicited-thought", "Subagent finished.");
      message("unsolicited-msg", "Subagent result: child-18");
      touchSession();
      if (unsolicitedStreamMs !== null) {
        let count = 1;
        while (!unsolicited.cancelled) {
          await new Promise((resolve) => {
            unsolicited.wake = resolve;
            setTimeout(resolve, unsolicitedStreamMs);
          });
          if (unsolicited.cancelled) break;
          message("unsolicited-msg", ` chunk-${count++}`);
        }
        touchSession();
      }
    } finally {
      unsolicited = null;
    }
  }, unsolicitedAfterMs);
}

// Waits between steps, delivering steered prompts and stopping a cancelled turn.
async function step() {
  await new Promise((resolve) => {
    turn.wake = resolve;
    setTimeout(resolve, delayMs);
  });
  if (turn.cancelled) throw CANCELLED;
  while (turn.steers.length > 0) {
    message(`steer-${++steersAnswered}`, `Steered: ${turn.steers.shift()}`);
  }
}

// Asks for permission the way OpenCode does: after the call's in-progress update, with the full
// tool call. Returns whether the call may run; a refused call is reported failed.
async function permitted(toolCall) {
  if (!askPermission) return true;
  const answer = await request("session/request_permission", {
    sessionId: session.id,
    toolCall,
    options: PERMISSION_OPTIONS,
  });
  const choice = answer.outcome.outcome === "selected" ? answer.outcome.optionId : "cancelled";
  message(`permission-${toolCall.toolCallId}`, `permission ${toolCall.toolCallId}: ${choice}`);
  if (choice === "once" || choice === "always") return true;
  update({
    sessionUpdate: "tool_call_update",
    toolCallId: toolCall.toolCallId,
    status: "failed",
    content: [{ type: "content", content: { type: "text", text: "The user rejected permission to use this tool call." } }],
  });
  return false;
}

async function shell() {
  const toolCallId = "call_1";
  const locations = [{ path: session.cwd }];
  update({
    sessionUpdate: "tool_call", toolCallId, name: "shell", title: "shell", kind: "execute",
    status: "pending", locations, rawInput: { cwd: session.cwd },
  });
  await step();
  const rawInput = { command: "echo probe", cwd: session.cwd };
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "in_progress", kind: "execute",
    title: "echo probe", locations, rawInput,
  });
  const asked = permitted({
    toolCallId, name: "shell", title: "echo probe", kind: "execute", status: "pending", locations, rawInput,
  });
  const second = concurrentAsks ? secondShell() : Promise.resolve();
  const allowed = await asked;
  await second;
  if (!allowed) return;
  await step();
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "completed", locations,
    content: [{ type: "content", content: { type: "text", text: "probe\n" } }],
    rawOutput: { metadata: { status: "completed", truncated: false, exit: 0 } },
  });
}

// Announced and asked for synchronously, so its request goes out right behind the first one's.
async function secondShell() {
  const toolCallId = "call_5";
  const locations = [{ path: session.cwd }];
  const rawInput = { command: "echo second", cwd: session.cwd };
  update({
    sessionUpdate: "tool_call", toolCallId, name: "shell", title: "shell", kind: "execute",
    status: "pending", locations, rawInput: { cwd: session.cwd },
  });
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "in_progress", kind: "execute",
    title: "echo second", locations, rawInput,
  });
  const allowed = await permitted({
    toolCallId, name: "shell", title: "echo second", kind: "execute", status: "pending", locations, rawInput,
  });
  if (!allowed) return;
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "completed", locations,
    content: [{ type: "content", content: { type: "text", text: "second\n" } }],
    rawOutput: { metadata: { status: "completed", truncated: false, exit: 0 } },
  });
}

async function read() {
  const toolCallId = "call_4";
  const locations = [{ path: join(session.cwd, "notes.txt") }];
  update({
    sessionUpdate: "tool_call", toolCallId, name: "read", title: "read", kind: "read",
    status: "pending", locations: [], rawInput: {},
  });
  await step();
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "in_progress", kind: "read",
    title: "read", locations, rawInput: { path: "notes.txt" },
  });
  await step();
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "completed", locations,
    content: [{ type: "content", content: { type: "text", text: "Read file notes.txt, lines 1-3\n1: line one\n2: line two\n3: line three" } }],
    rawOutput: { metadata: { truncated: false } },
  });
}

async function edit() {
  const toolCallId = "call_2";
  const path = join(session.cwd, "notes.txt");
  const locations = [{ path }];
  update({
    sessionUpdate: "tool_call", toolCallId, name: "edit", title: "edit", kind: "edit",
    status: "pending", locations: [], rawInput: {},
  });
  await step();
  const rawInput = { path: "notes.txt", oldString: "line two", newString: "line 2" };
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "in_progress", kind: "edit",
    title: "edit", locations, rawInput,
  });
  const diff = {
    type: "diff", path, oldText: "line one\nline two\nline three\n", newText: "line one\nline 2\nline three\n",
  };
  const allowed = await permitted({
    toolCallId, name: "edit", title: "notes.txt", kind: "edit", status: "pending", locations, rawInput,
    content: [diff],
  });
  if (!allowed) return;
  await step();
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "completed", locations,
    content: [{ type: "content", content: { type: "text", text: "Edited notes.txt (1 replacement)" } }, diff],
    rawOutput: {
      metadata: {
        files: [{ file: "notes.txt", patch: "@@ -2 +2 @@", status: "modified", additions: 1, deletions: 1 }],
        truncated: false,
      },
    },
  });
}

// OpenCode's write tool reports no diff at any point and, in the recording, asked for no
// permission even with `edit: ask`.
async function write() {
  const toolCallId = "call_3";
  const locations = [{ path: join(session.cwd, "probe.txt") }];
  update({
    sessionUpdate: "tool_call", toolCallId, name: "write", title: "write", kind: "edit",
    status: "pending", locations: [], rawInput: {},
  });
  await step();
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "in_progress", kind: "edit",
    title: "write", locations, rawInput: { path: "probe.txt", content: "hi" },
  });
  await step();
  update({
    sessionUpdate: "tool_call_update", toolCallId, status: "completed", locations,
    content: [{ type: "content", content: { type: "text", text: "Created file successfully: probe.txt" } }],
    rawOutput: { metadata: { truncated: false } },
  });
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// What the agent still sends between a `session/cancel` and its answer.
async function windDown() {
  if (windDownMs !== null) {
    await sleep(windDownMs);
    if (turn.running !== null) {
      update({
        sessionUpdate: "tool_call_update", toolCallId: turn.running, status: "failed",
        content: [{ type: "content", content: { type: "text", text: "Tool execution aborted" } }],
      });
    }
    await sleep(windDownMs);
    message("wind-down", "Stopping.");
    await sleep(windDownMs);
  }
  if (askOnCancel !== null) {
    const rawInput = { command: "echo cleanup", cwd: session.cwd };
    const asked = request("session/request_permission", {
      sessionId: session.id,
      toolCall: {
        toolCallId: "call_6", name: "shell", title: "echo cleanup", kind: "execute", status: "pending",
        locations: [{ path: session.cwd }], rawInput,
      },
      options: PERMISSION_OPTIONS,
    }).catch(() => null);
    if (askOnCancel === "wait") await asked;
  }
}

async function runTurn(prompt) {
  if (unsolicited !== null) {
    unsolicited.cancelled = true;
    unsolicited.wake();
  }
  turn = { cancelled: false, steers: [], wake: () => {}, running: null };
  try {
    const promptText = prompt
      .map((block) => (block.type === "text" ? block.text : `[${block.type}]`))
      .join("\n");
    update({ sessionUpdate: "available_commands_update", availableCommands: [] });
    if (switchModel !== null && modelOption()?.currentValue !== switchModel) {
      modelOption().currentValue = switchModel;
      saveModel();
      update({ sessionUpdate: "config_option_update", configOptions: session.options });
    }
    if (echoModel) message(`model-${updatesSent}`, `model: ${modelOption()?.currentValue}`);
    if (!session.mcpEchoed) {
      session.mcpEchoed = true;
      if (session.resumed) message("resumed", `Resumed ${session.id}`);
      message("mcp", `mcpServers: ${JSON.stringify(session.mcpServers)}`);
    }
    if (spawnChild !== null) {
      const toolCallId = "call_subagent_1";
      update({
        sessionUpdate: "tool_call", toolCallId, name: "subagent", title: "subagent", kind: "think",
        status: "pending", locations: [], rawInput: {},
      });
      update({
        sessionUpdate: "tool_call_update", toolCallId, status: "completed", locations: [],
        content: [{ type: "content", content: { type: "text", text: `The subagent is working in the background (sessionID: ${spawnChild}).` } }],
        rawOutput: { metadata: { sessionID: spawnChild, status: "running", truncated: false } },
      });
    }
    if (childMeta !== null) {
      update({
        sessionUpdate: "tool_call", toolCallId: `${childMeta}:call_child_1`, name: "shell",
        title: "Background task: echo child", kind: "execute", status: "completed",
        locations: [{ path: session.cwd }], rawInput: { command: "echo child", cwd: session.cwd },
        _meta: { "opencode/child-session": { id: childMeta, parentID: session.id, depth: 1, title: "Background task" } },
      });
    }
    message("msg_1", "Working on: ");
    await step();
    message("msg_1", promptText);
    await step();
    await shell();
    await step();
    await read();
    await step();
    await edit();
    await step();
    await write();
    await step();
    update({
      sessionUpdate: "config_option_update",
      configOptions: session.options,
    });
    message("msg_2", "Done.");
    update({ sessionUpdate: "usage_update", used: 4005, size: 200000 });
    touchSession();
    scheduleUnsolicited();
    return {
      stopReason: "end_turn",
      usage: { inputTokens: 4005, outputTokens: 51, totalTokens: 38143, thoughtTokens: 295, cachedReadTokens: 33792 },
      _meta: {},
    };
  } catch (error) {
    if (error === CANCELLED) {
      await windDown();
      touchSession();
      return { stopReason: "cancelled" };
    }
    throw error;
  } finally {
    turn = null;
  }
}

function openSession(id, params, resumed) {
  session = {
    id, cwd: params.cwd, mcpServers: params.mcpServers ?? [], mcpEchoed: false, resumed,
    options: initialOptions(),
  };
  const kept = resumed && sessionsPath !== null ? readSessions()[id]?.model : undefined;
  if (kept !== undefined && modelOption()) modelOption().currentValue = kept;
}

// OpenCode's answer to a `session/resume` of a session it does not have.
function sessionNotFound(sessionId) {
  return { code: INVALID_PARAMS, message: `Invalid params: session not found: ${sessionId}`, data: { sessionId } };
}

async function handleRequest(message) {
  const params = message.params ?? {};
  switch (message.method) {
    case "initialize": {
      const reopens = acceptResume || refuseResume || sessionsPath !== null;
      return {
        protocolVersion: 1,
        agentCapabilities: {
          loadSession: reopens,
          mcpCapabilities: { http: httpMcp, sse: false },
          promptCapabilities: { embeddedContext: true, image: true },
          sessionCapabilities: {
            additionalDirectories: {}, delete: {}, fork: {},
            ...(supportsClose ? { close: {} } : {}),
            ...(sessionsPath !== null ? { list: {} } : {}),
            ...(reopens ? { resume: {} } : {}),
          },
          _meta: { "opencode/child-session-updates": true },
        },
        authMethods: [{ description: "Run `opencode auth login` in the terminal", name: "Login with opencode", id: "opencode-login" }],
        _meta: { steering: { supported: steering } },
        agentInfo: { name: "OpenCode", version: "2.4.2" },
      };
    }
    case "session/new":
      if (authRequired) throw { code: AUTH_REQUIRED, message: "Authentication required" };
      openSession(`ses_new_${process.pid}_${nextSession++}`, params, false);
      touchSession();
      return { sessionId: session.id, configOptions: session.options };
    case "session/resume": {
      const known = sessionsPath === null ? acceptResume : params.sessionId in readSessions();
      if (refuseResume || (!known && sessionsPath !== null)) throw sessionNotFound(params.sessionId);
      if (!known) throw { code: METHOD_NOT_FOUND, message: "Method session/resume not found" };
      openSession(params.sessionId, params, true);
      return { configOptions: session.options };
    }
    case "session/list": {
      const sessions = Object.entries(readSessions())
        .filter(([, listed]) => params.cwd === undefined || listed.cwd === params.cwd)
        .map(([sessionId, listed]) => ({ sessionId, cwd: listed.cwd, title: "fake", updatedAt: listed.updatedAt }));
      return { sessions };
    }
    case "session/set_config_option":
      return setOption(params.configId, params.value);
    case "session/close":
      if (ignoreClose) return new Promise(() => {});
      return {};
    case "session/prompt":
      return runTurn(params.prompt ?? []);
    case "_session/steering": {
      if (turn === null || turn.cancelled) return { outcome: "promptRequired" };
      const text = (params.prompt ?? []).map((block) => block.text ?? "").join("");
      turn.steers.push(text);
      return { outcome: "injected" };
    }
    default:
      throw { code: METHOD_NOT_FOUND, message: `Method ${message.method} not found` };
  }
}

const reader = createInterface({ input: process.stdin, crlfDelay: Infinity });
reader.on("line", async (line) => {
  if (!line.trim()) return;
  let message;
  try {
    message = JSON.parse(line);
  } catch (error) {
    process.stderr.write(`bad json: ${error}\n`);
    return;
  }
  log("in", message);
  if (message.method !== undefined && message.id !== undefined) {
    try {
      const result = await handleRequest(message);
      send({ id: message.id, result });
    } catch (error) {
      send({
        id: message.id,
        error: { code: error.code ?? -32603, message: String(error.message ?? error), data: error.data },
      });
    }
  } else if (message.id !== undefined) {
    const waiter = pending.get(message.id);
    pending.delete(message.id);
    if (!waiter) return;
    if (message.error) waiter.reject(new Error(message.error.message));
    else waiter.resolve(message.result);
  } else if (message.method === "session/cancel") {
    if (turn !== null && !ignoreCancel) {
      turn.cancelled = true;
      turn.wake();
    } else if (unsolicited !== null && !ignoreCancel) {
      unsolicited.cancelled = true;
      unsolicited.wake();
    }
  }
});
reader.on("close", () => process.exit(0));
