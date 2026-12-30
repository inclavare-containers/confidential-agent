#!/usr/bin/env node
// Run the pinned distribution's actual execution adapters and approval hooks.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import net from "node:net";
import path from "node:path";
import { execFileSync } from "node:child_process";
import plugin from "../../../examples/openclaw/files/cai-pep-plugin/index.js";
import { patchOpenclaw } from "../../../examples/openclaw/files/patch-openclaw-cai-pep.js";

const installed = process.argv[2] || path.join(execFileSync("npm", ["root", "-g"], { encoding: "utf8" }).trim(), "openclaw");
const work = fs.mkdtempSync(path.join(os.tmpdir(), "cai-pep-runtime-test-"));
const dist = path.join(work, "dist");
const source = path.join(installed, "dist");
const resolver = Symbol.for("confidential-agent.cai-pep.resolve");
const socketPath = path.join(work, "pep.sock");
const requests = [];
const response = request => ({ id: request.id, result: { status: "ok", decision: "allow",
  stdout: "SANDBOX", stderr: "stderr", exit_code: 7, audit_id: "audit-test",
  backend: "docker", sandbox_profile: "default-docker", duration_ms: 1 } });
let reply = response;
const server = net.createServer({ allowHalfOpen: true }, socket => {
  let raw = "";
  socket.on("data", chunk => { raw += chunk; });
  socket.on("end", () => {
    const request = JSON.parse(raw);
    requests.push(request);
    const payload = reply(request);
    socket.end(typeof payload === "string" ? payload : JSON.stringify(payload));
  });
});

async function load(prefix, name) {
  for (const file of fs.readdirSync(dist)) {
    if (!file.startsWith(prefix) || !file.endsWith(".mjs")) continue;
    const mod = await import(path.join(dist, file));
    const fn = Object.values(mod).find(entry => entry?.name === name);
    if (fn) return fn;
  }
  throw new Error("Missing OpenClaw function " + name);
}

try {
  fs.mkdirSync(dist);
  // Keep the patched exec module private. Its other imports use the installed package.
  for (const file of fs.readdirSync(source)) {
    if (/^bash-tools-.*\.mjs$/.test(file)) {
      fs.copyFileSync(path.join(source, file), path.join(dist, file));
    } else {
      fs.symlinkSync(path.resolve(source, file), path.join(dist, file));
    }
  }
  fs.symlinkSync(path.resolve(installed, "node_modules"), path.join(work, "node_modules"));
  const file = path.join(dist, fs.readdirSync(dist).find(name => /^bash-tools-.*\.mjs$/.test(name)
    && fs.readFileSync(path.join(dist, name), "utf8").includes("function createExecTool(")));
  const original = fs.readFileSync(file, "utf8");
  const changed = original.replaceAll("assertSupportedExecParams(", "changedParams(");
  fs.writeFileSync(file, changed);
  assert.throws(() => patchOpenclaw(work), /expected one patch location/);
  assert.equal(fs.readFileSync(file, "utf8"), changed);
  fs.writeFileSync(file, original);
  patchOpenclaw(work);
  const patched = fs.readFileSync(file, "utf8");
  patchOpenclaw(work);
  assert.equal(fs.readFileSync(file, "utf8"), patched);
  const init = await load("hook-runner-global-", "initializeGlobalHookRunner");
  const wrap = await load("agent-tools.before-tool-call.wrapper-", "wrapToolWithBeforeToolCallHook");
  const adapt = await load("agent-tool-definition-adapter-", "toToolDefinitions");
  const create = await load("bash-tools-", "createExecTool");
  const ctx = { runId: "run-test", sessionKey: "agent:main:main", agentId: "main" };
  let handler;
  init({ typedHooks: [{ hookName: "before_tool_call", pluginId: "test", handler: event => handler(event) }] });
  const exec = create(ctx);
  const params = { command: "printf ORIGINAL", workdir: work };
  const noop = () => {};
  const register = pepRequired => plugin.register({ config: {}, pluginConfig: { socketPath, pepRequired },
    logger: { info: noop, error: noop } });
  await assert.rejects(exec.execute("missing", params), /plugin not loaded/);
  await new Promise(resolve => server.listen(socketPath, resolve));
  register(true);
  for (const tool of [wrap(exec, ctx), adapt([exec], ctx)[0]]) {
    const count = requests.length;
    handler = () => ({ block: true, blockReason: "veto" });
    assert.equal((await tool.execute("veto", params)).details.status, "blocked");
    handler = () => ({ requireApproval: { pluginId: "test", title: "Approve",
      description: "Pending", allowedDecisions: ["deny"], timeoutMs: 50 } });
    const pending = await tool.execute("pending", params).then(
      result => result.content[0].text, error => error.message);
    assert.match(pending, /Plugin approval required/);
    const cancelled = new AbortController();
    handler = () => { cancelled.abort(new Error("cancelled")); return {}; };
    await assert.rejects(tool.execute("cancel", params, cancelled.signal), /cancelled/);
    assert.equal(requests.length, count, "an unapproved command reached the socket");
    handler = () => ({params: {command: "printf ADJUSTED"}});
    const result = await tool.execute("ok", params);
    assert.equal(requests.length, count + 1);
    assert.equal(requests.at(-1).params.params.command, "printf ADJUSTED");
    assert.equal(requests.at(-1).params.session_key, ctx.sessionKey);
    assert.equal(result.stdout, "SANDBOX");
    assert.equal(result.stderr, "stderr");
    assert.equal(result.exitCode, 7);
    assert.equal(result.auditId, "audit-test");
    assert.equal(result.isError, true);
    assert.equal(result.content[0].text, "SANDBOX\nstderr");
  }
  for (const invalid of ["not-json", {}, { result: {} }, { id: "wrong", result: { status: "ok" } }]) {
    reply = () => invalid;
    await assert.rejects(exec.execute("invalid", params), /cai-pep/);
  }
  reply = () => ({error:{message:"policy",audit_id:"block-test"}});
  await assert.rejects(exec.execute("denied", params), /cai-pep deny: policy.*block-test/);
  await new Promise(resolve => server.close(resolve));
  await assert.rejects(exec.execute("offline", params), /cai-pep unavailable/);
  register(false);
  assert.equal(await globalThis[resolver](ctx, params), undefined);
  console.log("OpenClaw native wrappers, approvals, cancellation, sandbox execution and error handling passed");
} finally {
  if (server.listening) server.close();
  fs.rmSync(work, { recursive: true, force: true });
}
