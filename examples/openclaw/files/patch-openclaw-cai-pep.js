#!/usr/bin/env node

import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

// Patch the built-in exec implementation once. The gateway, MCP and agent
// adapters keep their native ordering of approval, validation and cancellation.
export function patchOpenclaw(root) {
  const dist = path.join(root, "dist");
  const files = fs.readdirSync(dist).filter(name => /^bash-tools-.*\.mjs$/.test(name));
  const candidates = files.map(file => path.join(dist, file))
    .map(file => ({ file, text: fs.readFileSync(file, "utf8") }))
    .filter(({ text }) => text.includes("function createExecTool("));
  if (candidates.length !== 1) throw new Error("expected one OpenClaw exec module");
  const [{ file, text }] = candidates;
  if (text.includes("confidential-agent.cai-pep.resolve")) return;

  // The published modules have minified local identifiers. Capture the
  // defaults, finalized params and abort signal from this execution site.
  const site = /const (\w+)=(\w+)\?\.createApprovalTransport\?\.\((\w+),(\w+)\);assertSupportedExecParams\((\w+)\);/g;
  const matches = [...text.matchAll(site)];
  if (matches.length !== 1) throw new Error("expected one patch location for OpenClaw exec");
  const [[marker, , defaults, call, signal, params]] = matches;
  const next = text.replace(marker, () => marker + `
    if (process.env.CA_DISABLE_PEP !== "1") {
      ${signal}?.throwIfAborted();
      const resolve = globalThis[Symbol.for("confidential-agent.cai-pep.resolve")];
      if (!resolve) throw new Error("cai-pep unavailable: plugin not loaded");
      const result = await resolve({
        runId: ${defaults}?.runId ?? ${call},
        sessionKey: ${defaults}?.runSessionKey ?? ${defaults}?.sessionKey,
        agentId: ${defaults}?.agentId,
      }, ${params});
      if (result !== undefined) return result;
      ${signal}?.throwIfAborted();
    }
  `);
  execFileSync(process.execPath, ["--check", "--input-type=module"], { input: next });
  fs.writeFileSync(file, next);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const root = process.argv[2] || path.join(execFileSync("npm", ["root", "-g"], { encoding: "utf8" }).trim(), "openclaw");
    patchOpenclaw(root);
  } catch (error) {
    console.error(`cai-pep patch failed: ${error.message}`);
    process.exit(1);
  }
}
