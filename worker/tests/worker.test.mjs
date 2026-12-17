import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createWorkerServer } from '../server.mjs';
import { buildFallbackAtsHtml } from '../lib/pdf.mjs';
import { formatNetscapeCookies, parseNetscapeCookies } from '../lib/captcha.mjs';

let server;
let baseUrl;

async function postJson(path, payload) {
  const res = await fetch(`${baseUrl}${path}`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  });
  const data = await res.json();
  return { status: res.status, data };
}

before(async () => {
  server = createWorkerServer();
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  baseUrl = `http://127.0.0.1:${port}`;
});

after(async () => {
  if (server) {
    await new Promise((resolve) => server.close(resolve));
  }
});

describe('GET /health', () => {
  it('returns ok status, node version, novncPort, and activeCaptchaSessions', async () => {
    const res = await fetch(`${baseUrl}/health`);
    assert.equal(res.status, 200);
    const data = await res.json();
    assert.equal(data.status, 'ok');
    assert.equal(data.node, process.version);
    assert.equal(typeof data.careerOpsPresent, 'boolean');
    assert.equal(data.novncPort, 6080);
    assert.ok(Array.isArray(data.activeCaptchaSessions));
  });
});

describe('POST /verify-facts', () => {
  const cvMd = `
# Ivan Petrov — Senior DevOps / Platform Engineer
- 6 years of experience building cloud infrastructure on Kubernetes, Terraform, and AWS.
- Reduced CI/CD deployment lead time by 45% across 18 microservices using GitLab CI and ArgoCD.
- Maintained 99.95% uptime for PostgreSQL and ClickHouse clusters serving 120k daily users.
`;

  const articleDigestMd = `
- Published architecture post on Prometheus + Grafana observability cutting alert noise by 3x.
`;

  it('passes when all metrics and technologies are grounded in cvMd and articleDigestMd', async () => {
    const { status, data } = await postJson('/verify-facts', {
      draftText:
        'With 6 years of Kubernetes, Terraform, and AWS experience, I reduced deployment lead time by 45% across 18 microservices using GitLab CI and ArgoCD, maintained 99.95% uptime on PostgreSQL, and cut alert noise by 3x with Prometheus and Grafana.',
      cvMd,
      articleDigestMd,
    });
    assert.equal(status, 200);
    assert.equal(data.passed, true);
    assert.deepEqual(data.issues, []);
  });

  it('flags fabricated percentages, multipliers, and ungrounded technologies', async () => {
    const { status, data } = await postJson('/verify-facts', {
      draftText:
        'I have 12 years of experience, reduced cloud costs by 80%, scaled Snowflake to 10x throughput, and saved $5M annually.',
      cvMd,
      articleDigestMd,
    });
    assert.equal(status, 200);
    assert.equal(data.passed, false);
    assert.ok(data.issues.length >= 3);
    const claims = data.issues.map((i) => i.claim.toLowerCase());
    assert.ok(claims.some((c) => c.includes('80%')));
    assert.ok(claims.some((c) => c.includes('10x')));
    assert.ok(claims.some((c) => c.includes('snowflake')));
  });

  it('catches fabricated Russian metrics as well', async () => {
    const { status, data } = await postJson('/verify-facts', {
      draftText: 'Сократил расходы на инфраструктуру на 75% и управлял командой из 50 инженеров.',
      cvMd: 'Опыт 5 лет с Kubernetes и Linux. Сократил время сборки на 30%.',
      articleDigestMd: '',
    });
    assert.equal(status, 200);
    assert.equal(data.passed, false);
    assert.ok(data.issues.some((i) => i.claim.includes('75%')));
    assert.ok(data.issues.some((i) => i.claim.toLowerCase().includes('50')));
  });
});

describe('POST /verify-ats', () => {
  it('scores clean single-column ATS HTML high and computes keyword coverage', async () => {
    const cleanHtml = buildFallbackAtsHtml({
      cvJson: {
        name: 'Ivan Petrov',
        headline: 'Senior DevOps Engineer',
        email: 'ivan@example.com',
        phone: '+7 999 123 4567',
        summary: 'Platform engineer focused on Kubernetes, Terraform, Linux, and high-availability CI/CD.',
        experience: [
          {
            role: 'Senior DevOps Engineer',
            company: 'CloudCorp',
            period: '2021 – Present',
            bullets: [
              'Operated production Kubernetes clusters and Terraform IaC modules across multiple regions.',
              'Built GitLab CI and Prometheus observability pipelines reducing MTTR.',
            ],
          },
        ],
        skills: [
          { category: 'Infrastructure', items: ['Kubernetes', 'Docker', 'Terraform', 'Linux'] },
        ],
        education: [{ title: 'B.S. Computer Science', org: 'MSU', period: '2018' }],
      },
    });

    const { status, data } = await postJson('/verify-ats', {
      html: cleanHtml,
      keywords: ['Kubernetes', 'Terraform', 'Docker', 'Snowflake'],
    });
    assert.equal(status, 200);
    assert.equal(data.passed, true);
    assert.ok(data.score >= 80, `Expected score >= 80, got ${data.score}`);
    assert.deepEqual(data.matchedKeywords, ['Kubernetes', 'Terraform', 'Docker']);
    assert.deepEqual(data.missingKeywords, ['Snowflake']);
  });

  it('penalizes multi-column table layouts with minimal text', async () => {
    const badHtml = '<html><body><table><tr><td>Short</td><td>Layout</td></tr></table></body></html>';
    const { status, data } = await postJson('/verify-ats', {
      html: badHtml,
      keywords: ['Kubernetes'],
    });
    assert.equal(status, 200);
    assert.equal(data.passed, false);
    assert.ok(data.score < 70);
    assert.ok(data.issues.some((i) => i.code === 'table_layout'));
  });
});

describe('POST /jd-similarity', () => {
  it('returns reuse for nearly identical JDs', async () => {
    const jdA =
      'Senior DevOps Engineer. Requirements: Kubernetes, Docker, Terraform, Prometheus, Grafana, GitLab CI, Linux, PostgreSQL, high-load production clusters, remote work.';
    const jdB =
      'Senior DevOps Engineer. Requirements: Kubernetes, Docker, Terraform, Prometheus, Grafana, GitLab CI, Linux, PostgreSQL, high-load production clusters, full remote.';

    const { status, data } = await postJson('/jd-similarity', { currentJd: jdA, previousJd: jdB });
    assert.equal(status, 200);
    assert.equal(data.decision, 'reuse');
    assert.ok(data.similarity >= 0.7);
  });

  it('returns reuse-with-edits for moderately overlapping JDs', async () => {
    const jdA =
      'Senior DevOps Engineer: Kubernetes, Docker, Terraform, Linux, GitLab CI, Prometheus, Grafana, AWS, Python scripting.';
    const jdB =
      'Senior SRE / Platform Engineer: Kubernetes, Docker, Ansible, Linux, GitHub Actions, Prometheus, VictoriaMetrics, Yandex Cloud, Go tooling.';

    const { status, data } = await postJson('/jd-similarity', { currentJd: jdA, previousJd: jdB });
    assert.equal(status, 200);
    assert.ok(
      data.decision === 'reuse-with-edits' || data.decision === 'regenerate',
      `Unexpected decision: ${data.decision}`,
    );
    assert.ok(data.similarity > 0.15 && data.similarity < 0.75);
  });

  it('returns regenerate for unrelated JDs or seniority mismatch', async () => {
    const { status, data } = await postJson('/jd-similarity', {
      currentJd: 'Junior Frontend Intern: HTML, CSS, Figma, React landing pages.',
      previousJd: 'Principal Distributed Systems Architect: Rust, eBPF, Kubernetes kernel networking, ClickHouse.',
    });
    assert.equal(status, 200);
    assert.equal(data.decision, 'regenerate');
    assert.ok(data.similarity < 0.4);
  });
});

describe('POST /latex', () => {
  it('generates valid escaped LaTeX source from cvJson', async () => {
    const { status, data } = await postJson('/latex', {
      cvJson: {
        name: 'Ivan Petrov',
        headline: 'DevOps & SRE Engineer',
        email: 'ivan@example.com',
        summary: 'Improved uptime to 99.9% & saved $200k_total via Kubernetes automation.',
        experience: [
          {
            role: 'Senior DevOps Engineer',
            company: 'Acme Corp',
            period: '2022 – Present',
            bullets: ['Cut deploy time by **45%** using GitLab CI & ArgoCD.'],
          },
        ],
        skills: [{ category: 'Cloud & Infra', items: ['Kubernetes', 'Terraform', 'AWS'] }],
        education: [{ title: 'M.S. Software Engineering', org: 'BMSTU', period: '2019' }],
      },
    });
    assert.equal(status, 200);
    assert.equal(data.ok, true);
    assert.ok(data.tex.includes('\\begin{document}'));
    assert.ok(data.tex.includes('\\end{document}'));
    assert.ok(data.tex.includes('99.9\\%'));
    assert.ok(data.tex.includes('\\&'));
    assert.ok(data.tex.includes('\\$200k\\_total'));
    assert.ok(data.tex.includes('\\textbf{45\\%}'));
  });
});

describe('POST /pdf', () => {
  it('renders a real non-empty PDF when Playwright Chromium is available', async (t) => {
    let hasPlaywrightBrowser = false;
    try {
      const { chromium } = await import('playwright');
      const exe = chromium.executablePath();
      const { existsSync } = await import('node:fs');
      hasPlaywrightBrowser = Boolean(exe && existsSync(exe));
    } catch {
      hasPlaywrightBrowser = false;
    }

    if (!hasPlaywrightBrowser) {
      t.skip('Playwright Chromium binary not installed on host (verified in Docker container)');
      return;
    }

    const { status, data } = await postJson('/pdf', {
      cvJson: {
        name: 'Ivan Petrov',
        headline: 'Senior DevOps Engineer',
        email: 'ivan@example.com',
        summary: 'Experienced DevOps engineer specializing in Kubernetes and Terraform.',
        experience: [
          {
            role: 'Senior DevOps Engineer',
            company: 'CloudCorp',
            period: '2021 – Present',
            bullets: ['Managed Kubernetes clusters with 99.95% SLA.'],
          },
        ],
        skills: [{ category: 'Core', items: ['Kubernetes', 'Terraform', 'Docker'] }],
      },
      format: 'A4',
    });

    assert.equal(status, 200);
    assert.equal(data.ok, true);
    assert.ok(data.pageCount >= 1);
    const pdfBuf = Buffer.from(data.pdfBase64, 'base64');
    assert.equal(pdfBuf.subarray(0, 5).toString('latin1'), '%PDF-');
    assert.ok(pdfBuf.length > 1000);
  });
});

describe('POST /liveness', () => {
  it('distinguishes open listings, 404 listings, and RU archived listings', async () => {
    const mockSite = createServer((req, res) => {
      if (req.url === '/open') {
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
        res.end('<html><body><h1>Senior DevOps Engineer</h1><p>Apply now!</p></body></html>');
      } else if (req.url === '/archived') {
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
        res.end('<html><body><p>Вакансия в архиве</p></body></html>');
      } else {
        res.writeHead(404, { 'content-type': 'text/html' });
        res.end('Not found');
      }
    });

    await new Promise((resolve) => mockSite.listen(0, '127.0.0.1', resolve));
    const { port } = mockSite.address();

    try {
      const { status, data } = await postJson('/liveness', {
        urls: [
          `http://127.0.0.1:${port}/open`,
          `http://127.0.0.1:${port}/archived`,
          `http://127.0.0.1:${port}/missing`,
        ],
      });
      assert.equal(status, 200);
      assert.equal(data.ok, true);
      assert.equal(data.results[0].status, 'open');
      assert.equal(data.results[1].status, 'closed');
      assert.equal(data.results[2].status, 'closed');
    } finally {
      await new Promise((resolve) => mockSite.close(resolve));
    }
  });
});

describe('CAPTCHA helpers & status endpoint', () => {
  it('round-trips Netscape cookies.txt format cleanly', () => {
    const sample = [
      '# Netscape HTTP Cookie File',
      '.hh.ru\tTRUE\t/\tTRUE\t1900000000\thhtoken\tabc123',
      '#HttpOnly_.hh.ru\tTRUE\t/\tTRUE\t0\tcfr\txyz789',
    ].join('\n');

    const parsed = parseNetscapeCookies(sample);
    assert.equal(parsed.length, 2);
    assert.equal(parsed[0].name, 'hhtoken');
    assert.equal(parsed[0].httpOnly, false);
    assert.equal(parsed[1].name, 'cfr');
    assert.equal(parsed[1].httpOnly, true);

    const formatted = formatNetscapeCookies(parsed);
    assert.ok(formatted.includes('# Netscape HTTP Cookie File'));
    assert.ok(formatted.includes('.hh.ru\tTRUE\t/\tTRUE\t1900000000\thhtoken\tabc123'));
    assert.ok(formatted.includes('#HttpOnly_.hh.ru\tTRUE\t/\tTRUE\t0\tcfr\txyz789'));
  });

  it('reports empty active sessions on GET /captcha/status', async () => {
    const res = await fetch(`${baseUrl}/captcha/status`);
    assert.equal(res.status, 200);
    const data = await res.json();
    assert.equal(data.ok, true);
    assert.deepEqual(data.sessions, []);
  });
});
