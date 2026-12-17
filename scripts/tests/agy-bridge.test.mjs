import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  ALLOWED_CLIS,
  buildFullPrompt,
  createBridgeServer,
  isAuthorized,
  prepareCliInvocation,
  validateModelName,
} from "../agy-bridge.mjs";

const execFileAsync = promisify(execFile);
const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BRIDGE_SCRIPT = path.resolve(__dirname, "../agy-bridge.mjs");

async function withServer(options, fn) {
  const server = createBridgeServer(options);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const baseUrl = `http://127.0.0.1:${port}`;
  try {
    return await fn(baseUrl);
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
}

describe("agy-bridge HTTP server", () => {
  it("GET /health returns status ok, defaultCli agy, and all allowed CLIs", async () => {
    await withServer(
      {
        token: "",
        mock: false,
        resolveCliBinary: (cli) => (cli === "agy" || cli === "codex" ? `/usr/local/bin/${cli}` : null),
      },
      async (baseUrl) => {
        const res = await fetch(`${baseUrl}/health`);
        assert.equal(res.status, 200);
        const body = await res.json();
        assert.equal(body.status, "ok");
        assert.equal(body.defaultCli, "agy");
        assert.deepEqual(Object.keys(body.availableClis).sort(), [...ALLOWED_CLIS].sort());
        assert.equal(body.availableClis.agy, true);
        assert.equal(body.availableClis.codex, true);
        assert.equal(body.availableClis.claude, false);
        assert.equal(body.availableClis.opencode, false);
        assert.equal(body.availableClis.qwen, false);
        assert.equal(body.availableClis.grok, false);
      },
    );
  });

  it("enforces Bearer auth when token is configured (rejects missing/invalid, accepts valid)", async () => {
    const secret = "top-secret-bridge-token-123";
    await withServer({ token: secret, mock: true }, async (baseUrl) => {
      // Missing Authorization header
      const noAuthHealth = await fetch(`${baseUrl}/health`);
      assert.equal(noAuthHealth.status, 401);

      const noAuthComplete = await fetch(`${baseUrl}/complete`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ prompt: "hello" }),
      });
      assert.equal(noAuthComplete.status, 401);

      // Wrong token
      const wrongToken = await fetch(`${baseUrl}/health`, {
        headers: { authorization: "Bearer wrong-token" },
      });
      assert.equal(wrongToken.status, 401);

      // Wrong scheme
      const wrongScheme = await fetch(`${baseUrl}/health`, {
        headers: { authorization: `Basic ${secret}` },
      });
      assert.equal(wrongScheme.status, 401);

      // Valid Bearer token on /health
      const okHealth = await fetch(`${baseUrl}/health`, {
        headers: { authorization: `Bearer ${secret}` },
      });
      assert.equal(okHealth.status, 200);
      const healthBody = await okHealth.json();
      assert.equal(healthBody.status, "ok");

      // Valid Bearer token on /complete
      const okComplete = await fetch(`${baseUrl}/complete`, {
        method: "POST",
        headers: {
          authorization: `Bearer ${secret}`,
          "content-type": "application/json",
        },
        body: JSON.stringify({ prompt: "ping" }),
      });
      assert.equal(okComplete.status, 200);
      const completeBody = await okComplete.json();
      assert.equal(completeBody.ok, true);
      assert.equal(completeBody.cli, "agy");
    });
  });

  it("POST /complete works in mock mode for default and explicit CLIs (text and JSON)", async () => {
    await withServer({ token: "", mock: true }, async (baseUrl) => {
      // Default CLI (agy) plain text
      const res1 = await fetch(`${baseUrl}/complete`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ prompt: "Evaluate this vacancy" }),
      });
      assert.equal(res1.status, 200);
      const body1 = await res1.json();
      assert.equal(body1.ok, true);
      assert.equal(body1.cli, "agy");
      assert.match(body1.text, /\[mock:agy\] Evaluate this vacancy/);
      assert.equal(typeof body1.durationMs, "number");

      // Explicit CLI (claude) with jsonMode
      const res2 = await fetch(`${baseUrl}/complete`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          cli: "claude",
          model: "claude-sonnet-4",
          systemPrompt: "Be concise",
          prompt: "Return status",
          jsonMode: true,
        }),
      });
      assert.equal(res2.status, 200);
      const body2 = await res2.json();
      assert.equal(body2.ok, true);
      assert.equal(body2.cli, "claude");
      assert.equal(body2.model, "claude-sonnet-4");
      const parsed = JSON.parse(body2.text);
      assert.equal(parsed.ok, true);
      assert.equal(parsed.cli, "claude");
      assert.equal(parsed.mock, true);
    });
  });

  it("POST /complete rejects unknown or shell-injected CLI names with 400", async () => {
    await withServer({ token: "", mock: true }, async (baseUrl) => {
      for (const badCli of ["bash", "sh", "python", "agy; whoami", "$(id)", "../bin/agy"]) {
        const res = await fetch(`${baseUrl}/complete`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ cli: badCli, prompt: "hello" }),
        });
        assert.equal(res.status, 400, `expected 400 for cli=${badCli}`);
        const body = await res.json();
        assert.equal(body.ok, false);
        assert.match(body.error, /Unsupported CLI/);
      }
    });
  });

  it("POST /complete validates prompt, model, and JSON body", async () => {
    await withServer({ token: "", mock: true }, async (baseUrl) => {
      // Empty prompt
      const emptyPrompt = await fetch(`${baseUrl}/complete`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ prompt: "   " }),
      });
      assert.equal(emptyPrompt.status, 400);

      // Flag-injection model name
      const badModel = await fetch(`${baseUrl}/complete`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ prompt: "hi", model: "--dangerously-skip-permissions" }),
      });
      assert.equal(badModel.status, 400);

      // Invalid JSON
      const badJson = await fetch(`${baseUrl}/complete`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: "{not-json",
      });
      assert.equal(badJson.status, 400);
    });
  });

  it("POST /complete returns 503 when CLI binary is missing and 502 on non-zero exit", async () => {
    await withServer(
      {
        token: "",
        mock: false,
        resolveCliBinary: (cli) => (cli === "agy" ? "/fake/agy" : null),
        runCliCommand: async ({ cli }) => ({
          ok: false,
          statusCode: 502,
          cli,
          exitCode: 1,
          error: "CLI 'agy' failed: auth expired",
          durationMs: 12,
        }),
      },
      async (baseUrl) => {
        const missing = await fetch(`${baseUrl}/complete`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ cli: "grok", prompt: "hello" }),
        });
        assert.equal(missing.status, 503);

        const failed = await fetch(`${baseUrl}/complete`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ cli: "agy", prompt: "hello" }),
        });
        assert.equal(failed.status, 502);
        const body = await failed.json();
        assert.equal(body.ok, false);
        assert.match(body.error, /auth expired/);
      },
    );
  });
});

describe("agy-bridge helpers and --self-test", () => {
  it("prepares safe argv arrays for every whitelisted CLI", async () => {
    const agy = await prepareCliInvocation({ cli: "agy", fullPrompt: "hi", model: "gemini-2.5-pro" });
    assert.deepEqual(agy.args, [
      "-p",
      "hi",
      "--output-format",
      "text",
      "--disable-slash-commands",
      "--model",
      "gemini-2.5-pro",
    ]);
    assert.equal(agy.stdinText, null);

    const claude = await prepareCliInvocation({ cli: "claude", fullPrompt: "hi", model: null });
    assert.deepEqual(claude.args, ["-p", "hi", "--output-format", "text"]);

    const codex = await prepareCliInvocation({ cli: "codex", fullPrompt: "hi", model: "o3" });
    assert.deepEqual(codex.args, ["exec", "--skip-git-repo-check", "-m", "o3", "hi"]);

    const opencode = await prepareCliInvocation({ cli: "opencode", fullPrompt: "hi", model: null });
    assert.deepEqual(opencode.args, ["run", "hi"]);

    const qwen = await prepareCliInvocation({ cli: "qwen", fullPrompt: "hi", model: null });
    assert.deepEqual(qwen.args, ["-p", "hi"]);

    const grok = await prepareCliInvocation({ cli: "grok", fullPrompt: "hi", model: null });
    assert.deepEqual(grok.args, ["-p", "hi"]);
  });

  it("handles large prompts via stdin for agy/claude/codex", async () => {
    const huge = "x".repeat(120_000);
    const agy = await prepareCliInvocation({ cli: "agy", fullPrompt: huge, model: null });
    assert.equal(agy.stdinText, huge);
    assert.ok(!agy.args.includes(huge));

    const codex = await prepareCliInvocation({ cli: "codex", fullPrompt: huge, model: null });
    assert.equal(codex.stdinText, huge);
    assert.ok(codex.args.includes("-"));
  });

  it("validates bearer tokens, models, and prompt assembly", () => {
    assert.equal(isAuthorized(undefined, ""), true);
    assert.equal(isAuthorized("Bearer abc", "abc"), true);
    assert.equal(isAuthorized("Bearer abd", "abc"), false);
    assert.equal(validateModelName("gpt-4o").valid, true);
    assert.equal(validateModelName("-bad").valid, false);
    const full = buildFullPrompt({ prompt: "Q", systemPrompt: "S", jsonMode: true });
    assert.match(full, /System instructions:\nS/);
    assert.match(full, /valid JSON only/);
  });

  it("runs --self-test successfully", async () => {
    const { stdout } = await execFileAsync(process.execPath, [BRIDGE_SCRIPT, "--self-test"]);
    assert.match(stdout, /Self-test PASSED/);
  });
});
