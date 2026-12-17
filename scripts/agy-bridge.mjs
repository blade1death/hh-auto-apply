#!/usr/bin/env node
/**
 * Career Hub Host CLI Bridge (agy-bridge.mjs)
 *
 * Pure Node.js 22+ ESM HTTP bridge exposing local subscription-backed AI CLIs
 * (agy by default, plus claude, codex, opencode, qwen, grok) to the Dockerized
 * Rust backend via http://host.docker.internal:8099.
 *
 * Zero external npm dependencies.
 */

import http from "node:http";
import { spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import fsp from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

export const ALLOWED_CLIS = Object.freeze([
  "agy",
  "claude",
  "codex",
  "opencode",
  "qwen",
  "grok",
]);

export const DEFAULT_CLI = "agy";
const DEFAULT_HOST = "127.0.0.1";
const DEFAULT_PORT = 8099;
const DEFAULT_TIMEOUT_MS = 120_000;
const MIN_TIMEOUT_MS = 1_000;
const MAX_TIMEOUT_MS = 600_000;
const MAX_BODY_BYTES = 2 * 1024 * 1024; // 2 MiB
const MAX_OUTPUT_BYTES = 10 * 1024 * 1024; // 10 MiB
const MAX_INLINE_PROMPT_BYTES = 100_000;

const ALLOWED_CLI_SET = new Set(ALLOWED_CLIS);

export function isAllowedCli(cli) {
  return typeof cli === "string" && ALLOWED_CLI_SET.has(cli);
}

/**
 * Safely resolve a whitelisted CLI binary from PATH (plus common local bin dirs)
 * without spawning any shell or interpolating user input.
 */
export function resolveCliBinary(cliName, envPath = process.env.PATH ?? "") {
  if (!isAllowedCli(cliName)) {
    return null;
  }

  const dirs = [];
  const seen = new Set();
  const addDir = (dir) => {
    if (!dir || seen.has(dir)) return;
    seen.add(dir);
    dirs.push(dir);
  };

  for (const part of envPath.split(path.delimiter)) {
    addDir(part.trim());
  }

  // Include standard macOS/Linux user-local locations in case PATH is minimal (e.g., LaunchAgent)
  const home = os.homedir();
  if (home) {
    addDir(path.join(home, ".local", "bin"));
  }
  addDir("/opt/homebrew/bin");
  addDir("/usr/local/bin");

  for (const dir of dirs) {
    const candidate = path.join(dir, cliName);
    try {
      const stat = fs.statSync(candidate);
      if (!stat.isFile()) continue;
      fs.accessSync(candidate, fs.constants.X_OK);
      return candidate;
    } catch {
      // Not present or not executable in this directory.
    }
  }

  return null;
}

export function detectAvailableClis(resolver = resolveCliBinary) {
  const result = {};
  for (const cli of ALLOWED_CLIS) {
    result[cli] = Boolean(resolver(cli));
  }
  return result;
}

function sha256Buffer(value) {
  return crypto.createHash("sha256").update(value, "utf8").digest();
}

export function isAuthorized(authHeader, expectedToken) {
  if (!expectedToken) {
    return true;
  }
  if (typeof authHeader !== "string" || !authHeader.startsWith("Bearer ")) {
    return false;
  }
  const provided = authHeader.slice("Bearer ".length).trim();
  if (!provided) {
    return false;
  }
  return crypto.timingSafeEqual(sha256Buffer(provided), sha256Buffer(expectedToken));
}

export function buildFullPrompt({ prompt, systemPrompt, jsonMode }) {
  const parts = [];
  if (typeof systemPrompt === "string" && systemPrompt.trim().length > 0) {
    parts.push(`System instructions:\n${systemPrompt.trim()}`);
  }
  parts.push(prompt);
  if (jsonMode) {
    parts.push("Respond with valid JSON only, without markdown code fences or extra commentary.");
  }
  return parts.join("\n\n");
}

export function validateModelName(model) {
  if (model === undefined || model === null || model === "") {
    return { valid: true, value: null };
  }
  if (typeof model !== "string") {
    return { valid: false, error: "Field 'model' must be a string" };
  }
  const trimmed = model.trim();
  if (!trimmed) {
    return { valid: true, value: null };
  }
  if (trimmed.length > 200) {
    return { valid: false, error: "Field 'model' exceeds maximum length of 200 characters" };
  }
  if (trimmed.startsWith("-") || /[\r\n\0]/.test(trimmed)) {
    return { valid: false, error: "Field 'model' contains invalid characters" };
  }
  return { valid: true, value: trimmed };
}

/**
 * Build argv (and optional stdin/tempFile) for a whitelisted CLI.
 * Always executed with shell: false.
 */
export async function prepareCliInvocation({ cli, fullPrompt, model }) {
  const byteLen = Buffer.byteLength(fullPrompt, "utf8");
  const isLarge = byteLen > MAX_INLINE_PROMPT_BYTES;
  let tempFilePath = null;

  switch (cli) {
    case "agy": {
      const args = ["-p"];
      if (!isLarge) {
        args.push(fullPrompt);
      }
      args.push("--output-format", "text", "--disable-slash-commands");
      if (model) {
        args.push("--model", model);
      }
      return { args, stdinText: isLarge ? fullPrompt : null, tempFilePath };
    }

    case "claude": {
      const args = ["-p"];
      if (!isLarge) {
        args.push(fullPrompt);
      }
      args.push("--output-format", "text");
      if (model) {
        args.push("--model", model);
      }
      return { args, stdinText: isLarge ? fullPrompt : null, tempFilePath };
    }

    case "codex": {
      const args = ["exec", "--skip-git-repo-check"];
      if (model) {
        args.push("-m", model);
      }
      if (isLarge) {
        args.push("-");
        return { args, stdinText: fullPrompt, tempFilePath };
      }
      args.push(fullPrompt);
      return { args, stdinText: null, tempFilePath };
    }

    case "opencode": {
      const args = ["run"];
      if (model) {
        args.push("-m", model);
      }
      if (isLarge) {
        tempFilePath = await writePromptTempFile(fullPrompt);
        args.push(`Read and follow the full instructions in ${tempFilePath}.`);
        return { args, stdinText: null, tempFilePath };
      }
      args.push(fullPrompt);
      return { args, stdinText: null, tempFilePath };
    }

    case "qwen": {
      const args = ["-p"];
      if (isLarge) {
        tempFilePath = await writePromptTempFile(fullPrompt);
        args.push(`Read and follow the full instructions in ${tempFilePath}.`);
      } else {
        args.push(fullPrompt);
      }
      if (model) {
        args.push("-m", model);
      }
      return { args, stdinText: null, tempFilePath };
    }

    case "grok": {
      const args = ["-p"];
      if (isLarge) {
        tempFilePath = await writePromptTempFile(fullPrompt);
        args.push(`Read and follow the full instructions in ${tempFilePath}.`);
      } else {
        args.push(fullPrompt);
      }
      if (model) {
        args.push("-m", model);
      }
      return { args, stdinText: null, tempFilePath };
    }

    default:
      throw new Error(`Unsupported CLI: ${cli}`);
  }
}

async function writePromptTempFile(content) {
  const name = `agy-bridge-prompt-${crypto.randomBytes(12).toString("hex")}.txt`;
  const filePath = path.join(os.tmpdir(), name);
  await fsp.writeFile(filePath, content, { encoding: "utf8", mode: 0o600 });
  return filePath;
}

export async function runCliCommand({ cli, executablePath, fullPrompt, model, timeoutMs }) {
  const startedAt = Date.now();
  const { args, stdinText, tempFilePath } = await prepareCliInvocation({
    cli,
    fullPrompt,
    model,
  });

  try {
    return await new Promise((resolve) => {
      const child = spawn(executablePath, args, {
        shell: false,
        stdio: ["pipe", "pipe", "pipe"],
        env: process.env,
      });

      const stdoutChunks = [];
      const stderrChunks = [];
      let stdoutBytes = 0;
      let stderrBytes = 0;
      let timedOut = false;
      let settled = false;
      let killTimer = null;

      const finish = (result) => {
        if (settled) return;
        settled = true;
        clearTimeout(timeoutTimer);
        if (killTimer) clearTimeout(killTimer);
        resolve(result);
      };

      const timeoutTimer = setTimeout(() => {
        timedOut = true;
        child.kill("SIGTERM");
        killTimer = setTimeout(() => {
          child.kill("SIGKILL");
        }, 2_000);
      }, timeoutMs);

      child.stdout.on("data", (chunk) => {
        if (stdoutBytes < MAX_OUTPUT_BYTES) {
          stdoutChunks.push(chunk);
          stdoutBytes += chunk.length;
        }
      });

      child.stderr.on("data", (chunk) => {
        if (stderrBytes < MAX_OUTPUT_BYTES) {
          stderrChunks.push(chunk);
          stderrBytes += chunk.length;
        }
      });

      child.on("error", (err) => {
        finish({
          ok: false,
          statusCode: err.code === "ENOENT" ? 503 : 500,
          cli,
          error: `Failed to start CLI '${cli}': ${err.message}`,
          durationMs: Date.now() - startedAt,
        });
      });

      child.on("close", (code, signal) => {
        const durationMs = Date.now() - startedAt;
        const stdout = Buffer.concat(stdoutChunks).toString("utf8").trim();
        const stderr = Buffer.concat(stderrChunks).toString("utf8").trim();

        if (timedOut) {
          finish({
            ok: false,
            statusCode: 504,
            cli,
            error: `CLI '${cli}' timed out after ${timeoutMs}ms`,
            durationMs,
          });
          return;
        }

        if (code !== 0) {
          const detail = stderr || stdout || (signal ? `terminated by signal ${signal}` : `exited with code ${code}`);
          finish({
            ok: false,
            statusCode: 502,
            cli,
            exitCode: code,
            error: `CLI '${cli}' failed: ${detail.slice(0, 2000)}`,
            durationMs,
          });
          return;
        }

        finish({
          ok: true,
          statusCode: 200,
          cli,
          model: model ?? null,
          text: stdout,
          durationMs,
        });
      });

      child.stdin.on("error", () => {
        // Ignore EPIPE if child exits before reading stdin.
      });

      if (stdinText !== null) {
        child.stdin.write(stdinText, "utf8");
      }
      child.stdin.end();
    });
  } finally {
    if (tempFilePath) {
      await fsp.unlink(tempFilePath).catch(() => {});
    }
  }
}

function sendJson(res, statusCode, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(statusCode, {
    "content-type": "application/json; charset=utf-8",
    "content-length": Buffer.byteLength(body),
    "cache-control": "no-store",
  });
  res.end(body);
}

function readJsonBody(req, maxBytes = MAX_BODY_BYTES) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;

    req.on("data", (chunk) => {
      total += chunk.length;
      if (total > maxBytes) {
        const err = new Error(`Request body exceeds ${maxBytes} bytes`);
        err.statusCode = 413;
        reject(err);
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });

    req.on("end", () => {
      const raw = Buffer.concat(chunks).toString("utf8").trim();
      if (!raw) {
        const err = new Error("Request body must be valid JSON");
        err.statusCode = 400;
        reject(err);
        return;
      }
      try {
        const parsed = JSON.parse(raw);
        if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
          const err = new Error("Request body must be a JSON object");
          err.statusCode = 400;
          reject(err);
          return;
        }
        resolve(parsed);
      } catch {
        const err = new Error("Invalid JSON body");
        err.statusCode = 400;
        reject(err);
      }
    });

    req.on("error", (err) => {
      err.statusCode = 400;
      reject(err);
    });
  });
}

function clampTimeout(rawTimeoutMs, fallbackMs) {
  if (rawTimeoutMs === undefined || rawTimeoutMs === null) {
    return fallbackMs;
  }
  const n = Number(rawTimeoutMs);
  if (!Number.isFinite(n)) {
    return fallbackMs;
  }
  return Math.max(MIN_TIMEOUT_MS, Math.min(MAX_TIMEOUT_MS, Math.floor(n)));
}

function buildMockResponse({ cli, prompt, model, jsonMode }) {
  const startedAt = Date.now();
  const preview = prompt.trim().slice(0, 160);
  const text = jsonMode
    ? JSON.stringify({
        ok: true,
        mock: true,
        cli,
        model: model ?? "mock-default",
        echo: preview,
      })
    : `[mock:${cli}] ${preview}`;

  return {
    ok: true,
    statusCode: 200,
    cli,
    model: model ?? "mock-default",
    text,
    durationMs: Date.now() - startedAt,
  };
}

export function createBridgeServer(options = {}) {
  const token = options.token ?? process.env.AGY_BRIDGE_TOKEN ?? "";
  const mockMode =
    options.mock ?? (process.env.AGY_BRIDGE_MOCK === "1" || process.env.AGY_BRIDGE_MOCK === "true");
  const defaultCli = isAllowedCli(options.defaultCli) ? options.defaultCli : DEFAULT_CLI;
  const defaultTimeoutMs = clampTimeout(
    options.defaultTimeoutMs ?? process.env.AGY_BRIDGE_TIMEOUT_MS,
    DEFAULT_TIMEOUT_MS,
  );
  const resolver = options.resolveCliBinary ?? resolveCliBinary;
  const runner = options.runCliCommand ?? runCliCommand;

  return http.createServer(async (req, res) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    const method = req.method ?? "GET";

    if (!isAuthorized(req.headers.authorization, token)) {
      sendJson(res, 401, {
        ok: false,
        error: "Unauthorized: valid Authorization: Bearer <AGY_BRIDGE_TOKEN> header required",
      });
      return;
    }

    if (url.pathname === "/health") {
      if (method !== "GET") {
        sendJson(res, 405, { ok: false, error: "Method not allowed" });
        return;
      }

      const availableClis = mockMode
        ? Object.fromEntries(ALLOWED_CLIS.map((cli) => [cli, true]))
        : detectAvailableClis(resolver);

      sendJson(res, 200, {
        status: "ok",
        availableClis,
        defaultCli,
        mock: mockMode,
      });
      return;
    }

    if (url.pathname === "/complete") {
      if (method !== "POST") {
        sendJson(res, 405, { ok: false, error: "Method not allowed" });
        return;
      }

      let body;
      try {
        body = await readJsonBody(req);
      } catch (err) {
        sendJson(res, err.statusCode ?? 400, {
          ok: false,
          error: err.message,
        });
        return;
      }

      const cli = body.cli === undefined || body.cli === null || body.cli === "" ? defaultCli : body.cli;
      if (!isAllowedCli(cli)) {
        sendJson(res, 400, {
          ok: false,
          error: `Unsupported CLI '${String(cli)}'. Allowed CLIs: ${ALLOWED_CLIS.join(", ")}`,
        });
        return;
      }

      if (typeof body.prompt !== "string" || body.prompt.trim().length === 0) {
        sendJson(res, 400, {
          ok: false,
          error: "Field 'prompt' must be a non-empty string",
        });
        return;
      }

      if (body.systemPrompt !== undefined && body.systemPrompt !== null && typeof body.systemPrompt !== "string") {
        sendJson(res, 400, {
          ok: false,
          error: "Field 'systemPrompt' must be a string when provided",
        });
        return;
      }

      const modelCheck = validateModelName(body.model);
      if (!modelCheck.valid) {
        sendJson(res, 400, { ok: false, error: modelCheck.error });
        return;
      }

      const jsonMode = Boolean(body.jsonMode);
      const timeoutMs = clampTimeout(body.timeoutMs, defaultTimeoutMs);

      if (mockMode) {
        const result = buildMockResponse({
          cli,
          prompt: body.prompt,
          model: modelCheck.value,
          jsonMode,
        });
        sendJson(res, 200, {
          ok: true,
          cli: result.cli,
          model: result.model,
          text: result.text,
          durationMs: result.durationMs,
        });
        return;
      }

      const executablePath = resolver(cli);
      if (!executablePath) {
        sendJson(res, 503, {
          ok: false,
          cli,
          error: `CLI '${cli}' is not installed or not found in PATH`,
          durationMs: 0,
        });
        return;
      }

      const fullPrompt = buildFullPrompt({
        prompt: body.prompt,
        systemPrompt: body.systemPrompt,
        jsonMode,
      });

      const result = await runner({
        cli,
        executablePath,
        fullPrompt,
        model: modelCheck.value,
        timeoutMs,
      });

      if (!result.ok) {
        sendJson(res, result.statusCode ?? 502, {
          ok: false,
          cli: result.cli,
          error: result.error,
          exitCode: result.exitCode,
          durationMs: result.durationMs,
        });
        return;
      }

      sendJson(res, 200, {
        ok: true,
        cli: result.cli,
        model: result.model,
        text: result.text,
        durationMs: result.durationMs,
      });
      return;
    }

    sendJson(res, 404, { ok: false, error: "Not found" });
  });
}

async function runSelfTest() {
  const token = `self-test-${crypto.randomBytes(8).toString("hex")}`;
  const server = createBridgeServer({ token, mock: true });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const baseUrl = `http://127.0.0.1:${port}`;

  try {
    // 1. Unauthorized check
    const unauth = await fetch(`${baseUrl}/health`);
    if (unauth.status !== 401) {
      throw new Error(`Expected 401 without token, got ${unauth.status}`);
    }

    // 2. Authorized /health check
    const health = await fetch(`${baseUrl}/health`, {
      headers: { Authorization: `Bearer ${token}` },
    });
    if (health.status !== 200) {
      throw new Error(`Expected 200 from /health, got ${health.status}`);
    }
    const healthJson = await health.json();
    if (healthJson.status !== "ok" || healthJson.defaultCli !== "agy") {
      throw new Error(`Unexpected /health payload: ${JSON.stringify(healthJson)}`);
    }

    // 3. Unknown CLI rejection
    const badCli = await fetch(`${baseUrl}/complete`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ cli: "rm -rf /", prompt: "hello" }),
    });
    if (badCli.status !== 400) {
      throw new Error(`Expected 400 for unknown CLI, got ${badCli.status}`);
    }

    // 4. Valid mock /complete
    const okComplete = await fetch(`${baseUrl}/complete`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ prompt: "Reply with ok", jsonMode: true }),
    });
    if (okComplete.status !== 200) {
      throw new Error(`Expected 200 from /complete, got ${okComplete.status}`);
    }
    const completeJson = await okComplete.json();
    if (!completeJson.ok || completeJson.cli !== "agy") {
      throw new Error(`Unexpected /complete payload: ${JSON.stringify(completeJson)}`);
    }
    const parsedInner = JSON.parse(completeJson.text);
    if (!parsedInner.ok) {
      throw new Error(`Expected mock JSON inner ok=true, got ${completeJson.text}`);
    }

    console.log("[agy-bridge] Self-test PASSED (4/4 checks)");
    return 0;
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
}

async function main() {
  if (process.argv.includes("--self-test")) {
    try {
      const code = await runSelfTest();
      process.exit(code);
    } catch (err) {
      console.error("[agy-bridge] Self-test FAILED:", err.message);
      process.exit(1);
    }
  }

  const host = (process.env.AGY_BRIDGE_HOST || DEFAULT_HOST).trim();
  const parsedPort = Number.parseInt(process.env.AGY_BRIDGE_PORT || String(DEFAULT_PORT), 10);
  const port = Number.isFinite(parsedPort) && parsedPort > 0 && parsedPort <= 65535 ? parsedPort : DEFAULT_PORT;
  const token = (process.env.AGY_BRIDGE_TOKEN || "").trim();
  const mockMode = process.env.AGY_BRIDGE_MOCK === "1" || process.env.AGY_BRIDGE_MOCK === "true";

  if (!token) {
    console.warn(
      "[agy-bridge] WARNING: AGY_BRIDGE_TOKEN is not set. Running in unauthenticated dev mode — set AGY_BRIDGE_TOKEN before exposing beyond localhost.",
    );
  }

  const server = createBridgeServer({ token, mock: mockMode });

  server.listen(port, host, () => {
    const available = mockMode ? "MOCK MODE (all CLIs simulated)" : JSON.stringify(detectAvailableClis());
    console.log(`[agy-bridge] Listening on http://${host}:${port} (defaultCli=${DEFAULT_CLI})`);
    console.log(`[agy-bridge] Available CLIs: ${available}`);
  });

  const shutdown = (signal) => {
    console.log(`[agy-bridge] Received ${signal}, shutting down...`);
    server.close(() => process.exit(0));
  };

  process.on("SIGINT", () => shutdown("SIGINT"));
  process.on("SIGTERM", () => shutdown("SIGTERM"));
}

const isEntrypoint =
  process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url;

if (isEntrypoint) {
  main();
}
