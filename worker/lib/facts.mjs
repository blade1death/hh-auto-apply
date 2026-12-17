import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { importCareerOpsModule } from './career-ops.mjs';

const TECH_CATALOG = [
  'Kubernetes', 'Docker', 'Terraform', 'Ansible', 'Helm', 'ArgoCD', 'Prometheus', 'Grafana',
  'ClickHouse', 'PostgreSQL', 'MySQL', 'Redis', 'Kafka', 'RabbitMQ', 'Elasticsearch', 'MongoDB',
  'AWS', 'GCP', 'Azure', 'Yandex Cloud', 'OpenStack', 'Istio', 'Envoy', 'Nginx', 'HAProxy',
  'Python', 'Go', 'Golang', 'Rust', 'Java', 'Kotlin', 'Scala', 'TypeScript', 'JavaScript',
  'Node.js', 'React', 'Next.js', 'Vue', 'Angular', 'Django', 'FastAPI', 'Flask', 'Spring Boot',
  'PyTorch', 'TensorFlow', 'Spark', 'Airflow', 'dbt', 'Snowflake', 'Databricks', 'Hadoop',
  'GitLab CI', 'GitHub Actions', 'Jenkins', 'Vault', 'Consul', 'Nomad', 'Linux', 'eBPF',
  'GraphQL', 'gRPC', 'C++', 'C#', '.NET', 'Swift', 'Ruby', 'PHP', 'Laravel', 'CKA', 'CKAD', 'CKS',
];

function stripHtmlAndMarkdown(text) {
  return String(text ?? '')
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, ' ')
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, ' ')
    .replace(/<[^>]+>/g, ' ')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/[*_`~]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

function normalizeNumberToken(raw) {
  return String(raw)
    .toLowerCase()
    .replace(/\u00a0/g, ' ')
    .replace(/(\d),(\d{3})\b/g, '$1$2')
    .replace(/(\d)\s+(\d{3})\b/g, '$1$2')
    .replace(/(\d),(\d{1,2})(?!\d)/g, '$1.$2')
    .replace(/\s+/g, ' ')
    .trim();
}

const METRIC_PATTERNS = [
  // Percentages: 45%, 99.95%, 30.5%
  { type: 'percentage', regex: /(?<![\p{L}\p{N}_])\d+(?:[.,]\d+)?\s*%/gu },
  // Multipliers: 3x, 10x, 2.5x, в 4 раза
  { type: 'multiplier', regex: /(?<![\p{L}\p{N}_])\d+(?:[.,]\d+)?\s*[xх×](?![\p{L}\p{N}_])/giu },
  { type: 'multiplier', regex: /(?<![\p{L}\p{N}_])в\s+\d+(?:[.,]\d+)?\s+раз(?:а)?(?![\p{L}\p{N}_])/giu },
  // Currency & scaled amounts: $2M, €500k, 10M+, 15 млн, 2 млрд
  { type: 'amount', regex: /[$€£₽]\s*\d+(?:[.,]\d+)?\s*(?:[kmb]|тыс|млн|млрд)?\+?(?![\p{L}\p{N}_])/giu },
  { type: 'amount', regex: /(?<![\p{L}\p{N}_])\d+(?:[.,]\d+)?\s*(?:k|m|b|million|billion|thousand|тыс\.?|млн\.?|млрд\.?)\+?(?=\s|$|[.,;:])/giu },
  // Durations / experience: 8 years, 5+ лет, 6 months, 3 года
  { type: 'duration', regex: /(?<![\p{L}\p{N}_])\d+(?:[.,]\d+)?\+?\s*(?:years?|yrs?|months?|mos?|weeks?|days?|лет|года|год|месяц(?:ев|а)?|недел[ьи]|дн(?:ей|я))(?![\p{L}\p{N}_])/giu },
  // Quantified team / scale nouns (EN + RU)
  {
    type: 'scale',
    regex: /(?<![\p{L}\p{N}_])\d+(?:[.,\d]*)?\+?\s*(?:engineers?|developers?|people|members?|users?|customers?|clients?|services?|microservices?|clusters?|nodes?|servers?|pods?|pipelines?|teams?|projects?|deployments?|incidents?|requests?|rps|qps|tps|ms|sec|seconds?|minutes?|hours?|tb|gb|pb|инженеров|инженера|разработчиков|разработчика|человек|пользователей|клиентов|сервисов|микросервисов|кластеров|нод|серверов|команд|проектов)(?![\p{L}\p{N}_])/giu,
  },
];

function extractMetricClaims(text) {
  const clean = stripHtmlAndMarkdown(text);
  const claims = new Map();

  for (const { type, regex } of METRIC_PATTERNS) {
    regex.lastIndex = 0;
    let match;
    while ((match = regex.exec(clean)) !== null) {
      const raw = match[0].trim();
      // Ignore obvious calendar years like 2020-2025 when matched standalone
      if (/^(?:19|20)\d{2}$/.test(raw)) continue;
      const norm = normalizeNumberToken(raw);
      if (!claims.has(norm)) {
        claims.set(norm, { type, raw, normalized: norm });
      }
    }
  }
  return [...claims.values()];
}

function extractNumericCore(norm) {
  const m = norm.match(/\d+(?:\.\d+)?/);
  return m ? m[0] : null;
}

function sourceSupportsMetric(claim, normalizedSource) {
  if (normalizedSource.includes(claim.normalized)) {
    return true;
  }
  // Handle spacing differences like "40 %" vs "40%" or "$2m" vs "$2 m"
  const compactClaim = claim.normalized.replace(/\s+/g, '');
  const compactSource = normalizedSource.replace(/\s+/g, '');
  if (compactSource.includes(compactClaim)) {
    return true;
  }
  // For percentage claims, verify the exact number + % exists in source
  if (claim.type === 'percentage') {
    const core = extractNumericCore(claim.normalized);
    if (core && compactSource.includes(`${core}%`)) {
      return true;
    }
  }
  return false;
}

function escapeRegExp(str) {
  return str.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function findMentionedTechs(text) {
  const clean = stripHtmlAndMarkdown(text);
  const found = [];
  for (const tech of TECH_CATALOG) {
    const pattern = new RegExp(`(?<![\\p{L}\\p{N}_])${escapeRegExp(tech)}(?![\\p{L}\\p{N}_])`, 'iu');
    if (pattern.test(clean)) {
      found.push(tech);
    }
  }
  return found;
}

async function runCareerOpsFactCheck(draftText, cvMd, articleDigestMd) {
  const mod = await importCareerOpsModule('verify-cv-facts.mjs');
  if (!mod || typeof mod.verifyFacts !== 'function') {
    return null;
  }

  const workDir = await mkdtemp(join(tmpdir(), 'career-ops-facts-'));
  try {
    const sourcePaths = [];
    if (cvMd && String(cvMd).trim()) {
      const cvPath = join(workDir, 'cv.md');
      await writeFile(cvPath, String(cvMd), 'utf-8');
      sourcePaths.push(cvPath);
    }
    if (articleDigestMd && String(articleDigestMd).trim()) {
      const digestPath = join(workDir, 'article-digest.md');
      await writeFile(digestPath, String(articleDigestMd), 'utf-8');
      sourcePaths.push(digestPath);
    }
    if (sourcePaths.length === 0) {
      return null;
    }

    return mod.verifyFacts(String(draftText), {
      sourcePaths,
      configPath: join(workDir, 'cv-facts.json'),
      cwd: workDir,
    });
  } catch {
    return null;
  } finally {
    await rm(workDir, { recursive: true, force: true }).catch(() => {});
  }
}

export async function verifyFactsGate({ draftText, cvMd = '', articleDigestMd = '' } = {}) {
  if (typeof draftText !== 'string' || !draftText.trim()) {
    throw new Error('draftText is required');
  }

  const combinedSource = [cvMd || '', articleDigestMd || ''].filter(Boolean).join('\n\n');
  const normalizedSource = normalizeNumberToken(stripHtmlAndMarkdown(combinedSource));
  const issues = [];
  const seenKeys = new Set();

  const addIssue = (issue) => {
    const normClaim = String(issue.claim || '')
      .toLowerCase()
      .replace(/^[$€£₽]\s*/, '')
      .replace(/\s+/g, '');
    const key = `${issue.type}:${normClaim}`;
    if (!seenKeys.has(key)) {
      seenKeys.add(key);
      issues.push(issue);
    }
  };

  // 1. Run career-ops verify-cv-facts.mjs when available
  const careerOpsResult = await runCareerOpsFactCheck(draftText, cvMd, articleDigestMd);
  if (careerOpsResult) {
    for (const metric of careerOpsResult.invented || []) {
      addIssue({
        type: 'ungrounded_metric',
        severity: 'error',
        claim: String(metric),
        message: `Metric "${metric}" in draft is not grounded in CV or article digest.`,
        source: 'career-ops',
      });
    }
    for (const fact of careerOpsResult.unsupportedFacts || []) {
      const claim = typeof fact === 'string' ? fact : (fact?.value || JSON.stringify(fact));
      addIssue({
        type: 'ungrounded_fact',
        severity: 'error',
        claim,
        message: `Claim "${claim}" is not grounded in CV or article digest.`,
        source: 'career-ops',
      });
    }
    for (const forbidden of careerOpsResult.forbidden || []) {
      addIssue({
        type: 'forbidden_phrase',
        severity: 'error',
        claim: String(forbidden),
        message: `Forbidden phrase detected: "${forbidden}".`,
        source: 'career-ops',
      });
    }
  }

  // 2. Deterministic multilingual (EN + RU) metric & tech claim verifier
  const draftMetrics = extractMetricClaims(draftText);
  for (const claim of draftMetrics) {
    if (!sourceSupportsMetric(claim, normalizedSource)) {
      addIssue({
        type: 'ungrounded_metric',
        severity: 'error',
        claim: claim.raw,
        message: `Metric "${claim.raw}" (${claim.type}) was not found in source CV or article digest.`,
        source: 'deterministic-gate',
      });
    }
  }

  if (combinedSource.trim()) {
    const draftTechs = findMentionedTechs(draftText);
    const sourceTechs = new Set(findMentionedTechs(combinedSource).map((t) => t.toLowerCase()));
    for (const tech of draftTechs) {
      if (!sourceTechs.has(tech.toLowerCase())) {
        addIssue({
          type: 'ungrounded_tech',
          severity: 'error',
          claim: tech,
          message: `Technology/certification claim "${tech}" is absent from source CV and article digest.`,
          source: 'deterministic-gate',
        });
      }
    }
  }

  const blockingIssues = issues.filter((i) => i.severity === 'error');
  return {
    passed: blockingIssues.length === 0,
    issues,
    engine: careerOpsResult ? 'career-ops+deterministic' : 'deterministic',
  };
}
