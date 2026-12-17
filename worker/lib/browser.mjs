const CLOSED_MARKERS = [
  /вакансия\s+в\s+архиве/i,
  /вакансия\s+закрыта/i,
  /вакансия\s+не\s+найдена/i,
  /вакансия\s+удалена/i,
  /при[её]м\s+откликов\s+закрыт/i,
  /no\s+longer\s+accepting\s+applications/i,
  /this\s+job\s+(?:is\s+)?(?:no\s+longer\s+available|has\s+expired|has\s+been\s+closed)/i,
  /position\s+has\s+been\s+filled/i,
  /job\s+(?:not\s+found|expired|closed)/i,
  /page\s+not\s+found/i,
  /posting\s+has\s+closed/i,
];

function detectClosedReason(bodyText) {
  const sample = String(bodyText || '').slice(0, 80_000);
  for (const re of CLOSED_MARKERS) {
    const match = sample.match(re);
    if (match) return match[0];
  }
  return null;
}

async function checkSingleUrlHttp(url, timeoutMs) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(url, {
      method: 'GET',
      redirect: 'follow',
      signal: controller.signal,
      headers: {
        'user-agent':
          'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36',
        accept: 'text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8',
        'accept-language': 'ru-RU,ru;q=0.9,en-US;q=0.8,en;q=0.7',
      },
    });
    const statusCode = res.status;
    const finalUrl = res.url || url;

    if (statusCode === 404 || statusCode === 410) {
      return { url, finalUrl, status: 'closed', statusCode, reason: `HTTP ${statusCode}`, method: 'http' };
    }
    if (statusCode >= 500) {
      return { url, finalUrl, status: 'unknown', statusCode, reason: `HTTP ${statusCode}`, method: 'http' };
    }

    const html = await res.text();
    const closedMarker = detectClosedReason(html);
    if (closedMarker) {
      return {
        url,
        finalUrl,
        status: 'closed',
        statusCode,
        reason: `Matched closed marker: "${closedMarker}"`,
        method: 'http',
      };
    }

    if (statusCode === 403 || statusCode === 429) {
      return {
        url,
        finalUrl,
        status: 'unknown',
        statusCode,
        reason: `HTTP ${statusCode} (rate-limited or bot-protected)`,
        method: 'http',
      };
    }

    return {
      url,
      finalUrl,
      status: statusCode >= 200 && statusCode < 400 ? 'open' : 'unknown',
      statusCode,
      reason: 'Active listing',
      method: 'http',
    };
  } catch (err) {
    return {
      url,
      finalUrl: url,
      status: 'unknown',
      statusCode: null,
      reason: err?.name === 'AbortError' ? 'Request timed out' : String(err?.message || err),
      method: 'http',
    };
  } finally {
    clearTimeout(timer);
  }
}

export async function extractPage({ url, waitSelector = '', timeoutMs = 30_000 } = {}) {
  if (!url || typeof url !== 'string') {
    throw new Error('url is required');
  }
  const parsed = new URL(url);
  if (!['http:', 'https:'].includes(parsed.protocol)) {
    throw new Error('Only http and https URLs are supported');
  }

  const boundedTimeout = Math.max(2000, Math.min(Number(timeoutMs) || 30_000, 90_000));
  const { chromium } = await import('playwright');

  const browser = await chromium.launch({
    headless: true,
    args: ['--no-sandbox', '--disable-setuid-sandbox', '--disable-dev-shm-usage'],
  });

  try {
    const context = await browser.newContext({
      locale: 'ru-RU',
      viewport: { width: 1366, height: 900 },
      userAgent:
        'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36',
    });
    const page = await context.newPage();
    await page.goto(url, { waitUntil: 'domcontentloaded', timeout: boundedTimeout });

    if (waitSelector && typeof waitSelector === 'string') {
      await page.waitForSelector(waitSelector, { timeout: boundedTimeout }).catch(() => {});
    } else {
      await page.waitForLoadState('networkidle', { timeout: Math.min(8000, boundedTimeout) }).catch(() => {});
    }

    const title = await page.title();
    const html = await page.content();
    const text = await page.evaluate(() => (document.body ? document.body.innerText : '')).catch(() => '');
    const finalUrl = page.url();

    await context.close();
    return {
      ok: true,
      url,
      finalUrl,
      title,
      text: String(text || '').trim(),
      html,
    };
  } finally {
    await browser.close().catch(() => {});
  }
}

export async function checkLiveness({ urls = [], useBrowserFallback = false, timeoutMs = 15_000 } = {}) {
  if (!Array.isArray(urls) || urls.length === 0) {
    throw new Error('urls array is required');
  }

  const boundedTimeout = Math.max(2000, Math.min(Number(timeoutMs) || 15_000, 60_000));
  const results = [];

  for (const rawUrl of urls) {
    const url = String(rawUrl || '').trim();
    if (!url) continue;

    let parsed;
    try {
      parsed = new URL(url);
      if (!['http:', 'https:'].includes(parsed.protocol)) {
        results.push({ url, status: 'invalid', statusCode: null, reason: 'Unsupported URL scheme' });
        continue;
      }
    } catch {
      results.push({ url, status: 'invalid', statusCode: null, reason: 'Invalid URL' });
      continue;
    }

    let check = await checkSingleUrlHttp(url, boundedTimeout);

    if (useBrowserFallback && check.status === 'unknown') {
      try {
        const extracted = await extractPage({ url, timeoutMs: boundedTimeout });
        const closedMarker = detectClosedReason(extracted.text || extracted.html);
        if (closedMarker) {
          check = {
            url,
            finalUrl: extracted.finalUrl,
            status: 'closed',
            statusCode: check.statusCode,
            reason: `Playwright matched closed marker: "${closedMarker}"`,
            method: 'playwright',
          };
        } else if (extracted.text.length > 80) {
          check = {
            url,
            finalUrl: extracted.finalUrl,
            status: 'open',
            statusCode: check.statusCode,
            reason: 'Rendered active listing via Playwright',
            method: 'playwright',
          };
        }
      } catch (err) {
        check.reason = `${check.reason}; Playwright fallback failed: ${err?.message || err}`;
      }
    }

    results.push(check);
  }

  return {
    ok: true,
    total: results.length,
    results,
  };
}
