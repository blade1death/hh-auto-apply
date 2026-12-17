import { createServer } from 'node:http';
import { pathToFileURL } from 'node:url';
import { isCareerOpsPresent } from './lib/career-ops.mjs';
import { buildCvLatex, renderPdf } from './lib/pdf.mjs';
import { verifyFactsGate } from './lib/facts.mjs';
import { computeJdSimilarity, verifyAts } from './lib/ats.mjs';
import { checkLiveness, extractPage } from './lib/browser.mjs';
import {
  closeAllCaptchaSessions,
  finishCaptchaSession,
  getCaptchaStatus,
  openCaptchaSession,
} from './lib/captcha.mjs';
import { scanGlobal } from './lib/scan.mjs';

const MAX_BODY_BYTES = Number(process.env.WORKER_MAX_BODY_BYTES || 15 * 1024 * 1024);

function sendJson(res, statusCode, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(statusCode, {
    'content-type': 'application/json; charset=utf-8',
    'content-length': Buffer.byteLength(body),
  });
  res.end(body);
}

async function readJsonBody(req) {
  const chunks = [];
  let totalBytes = 0;

  for await (const chunk of req) {
    totalBytes += chunk.length;
    if (totalBytes > MAX_BODY_BYTES) {
      const err = new Error(`Request body exceeds ${MAX_BODY_BYTES} bytes`);
      err.statusCode = 413;
      throw err;
    }
    chunks.push(chunk);
  }

  if (chunks.length === 0) {
    return {};
  }

  const raw = Buffer.concat(chunks).toString('utf-8').trim();
  if (!raw) return {};

  try {
    return JSON.parse(raw);
  } catch {
    const err = new Error('Invalid JSON request body');
    err.statusCode = 400;
    throw err;
  }
}

function makeBadRequest(message) {
  const err = new Error(message);
  err.statusCode = 400;
  return err;
}

export function createWorkerServer() {
  const novncPort = Number(process.env.NOVNC_PORT || 6080);

  return createServer(async (req, res) => {
    const method = (req.method || 'GET').toUpperCase();
    const urlObj = new URL(req.url || '/', 'http://127.0.0.1');
    const pathname = urlObj.pathname.replace(/\/+$/, '') || '/';

    try {
      if (method === 'GET' && pathname === '/health') {
        return sendJson(res, 200, {
          status: 'ok',
          node: process.version,
          careerOpsPresent: isCareerOpsPresent(),
          novncPort,
          activeCaptchaSessions: getCaptchaStatus(),
        });
      }

      if (method === 'GET' && pathname === '/captcha/status') {
        const sessions = getCaptchaStatus();
        return sendJson(res, 200, {
          ok: true,
          count: sessions.length,
          sessions,
        });
      }

      if (method !== 'POST') {
        const knownPaths = new Set([
          '/health',
          '/pdf',
          '/latex',
          '/verify-facts',
          '/verify-ats',
          '/jd-similarity',
          '/liveness',
          '/extract-page',
          '/scan-global',
          '/captcha/open',
          '/captcha/finish',
          '/captcha/status',
        ]);
        if (knownPaths.has(pathname)) {
          return sendJson(res, 405, { ok: false, error: `Method ${method} not allowed for ${pathname}` });
        }
        return sendJson(res, 404, { ok: false, error: `Route not found: ${pathname}` });
      }

      const body = await readJsonBody(req);

      switch (pathname) {
        case '/pdf': {
          const cvJson = body.cvJson ?? body.cv_json;
          const cvMd = body.cvMd ?? body.cv_md;
          const html = body.html;
          const outputName = body.outputName ?? body.output_name;
          const format = body.format || 'A4';
          const savePath = body.savePath ?? body.save_path;
          const saveToDisk = Boolean(body.saveToDisk ?? body.save_to_disk ?? false);

          if (!cvJson && !cvMd && !html) {
            throw makeBadRequest('One of cvJson, cvMd, or html is required');
          }
          const result = await renderPdf({
            cvJson,
            cvMd,
            html,
            outputName,
            format,
            savePath,
            saveToDisk,
          });
          return sendJson(res, 200, result);
        }

        case '/latex': {
          const cvJson = body.cvJson ?? body.cv_json;
          if (!cvJson || typeof cvJson !== 'object') {
            throw makeBadRequest('cvJson object is required');
          }
          const result = await buildCvLatex({ cvJson });
          return sendJson(res, 200, result);
        }

        case '/verify-facts': {
          const draftText = body.draftText ?? body.draft_text;
          const cvMd = body.cvMd ?? body.cv_md ?? '';
          const articleDigestMd = body.articleDigestMd ?? body.article_digest_md ?? '';
          if (typeof draftText !== 'string' || !draftText.trim()) {
            throw makeBadRequest('draftText string is required');
          }
          const result = await verifyFactsGate({ draftText, cvMd, articleDigestMd });
          return sendJson(res, 200, result);
        }

        case '/verify-ats': {
          const html = body.html ?? '';
          const pdfBase64 = body.pdfBase64 ?? body.pdf_base64 ?? '';
          const keywords = body.keywords ?? [];
          if (!html && !pdfBase64) {
            throw makeBadRequest('At least one of html or pdfBase64 is required');
          }
          const result = await verifyAts({ html, pdfBase64, keywords });
          return sendJson(res, 200, result);
        }

        case '/jd-similarity': {
          const currentJd = body.currentJd ?? body.current_jd;
          const previousJd = body.previousJd ?? body.previous_jd;
          if (typeof currentJd !== 'string' || typeof previousJd !== 'string') {
            throw makeBadRequest('currentJd and previousJd strings are required');
          }
          const result = await computeJdSimilarity({ currentJd, previousJd });
          return sendJson(res, 200, result);
        }

        case '/liveness': {
          const urls = body.urls;
          const useBrowserFallback = Boolean(body.useBrowserFallback ?? body.use_browser_fallback ?? false);
          const timeoutMs = body.timeoutMs ?? body.timeout_ms;
          if (!Array.isArray(urls) || urls.length === 0) {
            throw makeBadRequest('urls non-empty array is required');
          }
          const result = await checkLiveness({ urls, useBrowserFallback, timeoutMs });
          return sendJson(res, 200, result);
        }

        case '/extract-page': {
          const url = body.url;
          const waitSelector = body.waitSelector ?? body.wait_selector ?? '';
          const timeoutMs = body.timeoutMs ?? body.timeout_ms;
          if (!url || typeof url !== 'string') {
            throw makeBadRequest('url string is required');
          }
          const result = await extractPage({ url, waitSelector, timeoutMs });
          return sendJson(res, 200, result);
        }

        case '/scan-global': {
          const portalsYaml = body.portalsYaml ?? body.portals_yaml;
          const limit = body.limit;
          const timeoutMs = body.timeoutMs ?? body.timeout_ms;
          const result = await scanGlobal({ portalsYaml, limit, timeoutMs });
          return sendJson(res, result.ok ? 200 : 503, result);
        }

        case '/captcha/open': {
          const accountId = body.accountId ?? body.account_id;
          const url = body.url;
          const cookiesText = body.cookiesText ?? body.cookies_text;
          if (!accountId || !url) {
            throw makeBadRequest('accountId and url are required');
          }
          const result = await openCaptchaSession({ accountId, url, cookiesText });
          return sendJson(res, 200, result);
        }

        case '/captcha/finish': {
          const accountId = body.accountId ?? body.account_id;
          if (!accountId) {
            throw makeBadRequest('accountId is required');
          }
          const result = await finishCaptchaSession({ accountId });
          return sendJson(res, 200, result);
        }

        default:
          return sendJson(res, 404, { ok: false, error: `Route not found: ${pathname}` });
      }
    } catch (err) {
      const statusCode = Number(err?.statusCode) || 500;
      const message = err?.message || 'Internal server error';
      if (statusCode >= 500) {
        console.error(`[worker] ${method} ${pathname} error:`, err);
      }
      return sendJson(res, statusCode, { ok: false, error: message });
    }
  });
}

const isDirectExecution =
  process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href;

if (isDirectExecution) {
  const port = Number(process.env.WORKER_PORT || 3100);
  const host = process.env.WORKER_HOST || '0.0.0.0';
  const server = createWorkerServer();

  server.listen(port, host, () => {
    console.log(
      `[career-ops-worker] Listening on http://${host}:${port} (node=${process.version}, careerOpsPresent=${isCareerOpsPresent()})`,
    );
  });

  const shutdown = async (signal) => {
    console.log(`[career-ops-worker] Received ${signal}, shutting down...`);
    await closeAllCaptchaSessions();
    server.close(() => process.exit(0));
    setTimeout(() => process.exit(1), 5000).unref();
  };

  process.on('SIGTERM', () => void shutdown('SIGTERM'));
  process.on('SIGINT', () => void shutdown('SIGINT'));
}
