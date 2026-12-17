import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { hasCareerOpsFile, runCareerOpsScript } from './career-ops.mjs';

function extractJsonPayload(stdout) {
  const text = String(stdout || '').trim();
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    // Attempt to find the last JSON object/array block in mixed output
    const firstBrace = text.indexOf('{');
    const lastBrace = text.lastIndexOf('}');
    if (firstBrace !== -1 && lastBrace > firstBrace) {
      try {
        return JSON.parse(text.slice(firstBrace, lastBrace + 1));
      } catch {
        // ignore
      }
    }
    return null;
  }
}

function normalizeJobRecord(item) {
  if (!item || typeof item !== 'object') return null;
  return {
    id: item.id || item.externalId || item.url || null,
    title: item.title || item.role || item.name || '',
    company: item.company || item.employer || item.org || '',
    url: item.url || item.link || item.applyUrl || '',
    location: item.location || '',
    source: item.source || item.api || item.portal || 'career-ops',
    publishedAt: item.publishedAt || item.updatedAt || item.createdAt || null,
  };
}

export async function scanGlobal({ portalsYaml, limit = 50, timeoutMs = 90_000 } = {}) {
  if (!hasCareerOpsFile('scan.mjs')) {
    return {
      ok: false,
      error: 'career-ops scan.mjs is not installed in CAREER_OPS_DIR',
      count: 0,
      jobs: [],
    };
  }

  const maxLimit = Math.max(1, Math.min(Number(limit) || 50, 500));
  const workDir = await mkdtemp(join(tmpdir(), 'career-ops-scan-'));

  try {
    await mkdir(join(workDir, 'data'), { recursive: true });
    await mkdir(join(workDir, 'config'), { recursive: true });

    const portalsPath = join(workDir, 'portals.yml');
    const yamlContent =
      typeof portalsYaml === 'string' && portalsYaml.trim()
        ? portalsYaml
        : 'title_filter:\n  positive: []\n  negative: []\ntracked_companies: []\nsearch_queries: []\n';

    await writeFile(portalsPath, yamlContent, 'utf-8');

    const { stdout, stderr } = await runCareerOpsScript('scan.mjs', ['--dry-run', '--json'], {
      cwd: workDir,
      env: {
        CAREER_OPS_ROOT: workDir,
        CAREER_OPS_PORTALS: portalsPath,
        CAREER_OPS_SCAN_HISTORY: join(workDir, 'data', 'scan-history.tsv'),
      },
      timeoutMs: Math.max(10_000, Math.min(Number(timeoutMs) || 90_000, 180_000)),
    });

    const parsed = extractJsonPayload(stdout);
    const rawJobs = Array.isArray(parsed)
      ? parsed
      : Array.isArray(parsed?.jobs)
        ? parsed.jobs
        : Array.isArray(parsed?.offers)
          ? parsed.offers
          : Array.isArray(parsed?.newJobs)
            ? parsed.newJobs
            : Array.isArray(parsed?.results)
              ? parsed.results
              : [];

    const jobs = rawJobs.map(normalizeJobRecord).filter(Boolean).slice(0, maxLimit);
    return {
      ok: true,
      count: jobs.length,
      jobs,
      warnings: stderr ? stderr.split(/\r?\n/).filter(Boolean).slice(0, 20) : [],
    };
  } finally {
    await rm(workDir, { recursive: true, force: true }).catch(() => {});
  }
}
