import { importCareerOpsModule } from './career-ops.mjs';

function stripHtmlToText(html) {
  return String(html || '')
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, ' ')
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, ' ')
    .replace(/<[^>]+>/g, ' ')
    .replace(/&nbsp;/gi, ' ')
    .replace(/&amp;/gi, '&')
    .replace(/&lt;/gi, '<')
    .replace(/&gt;/gi, '>')
    .replace(/\s+/g, ' ')
    .trim();
}

export async function extractPdfText(pdfBase64) {
  const buffer = Buffer.from(String(pdfBase64), 'base64');
  if (buffer.length < 5 || buffer.subarray(0, 5).toString('latin1') !== '%PDF-') {
    throw new Error('Invalid PDF payload (missing %PDF- header)');
  }

  try {
    const pdfjs = await import('pdfjs-dist/legacy/build/pdf.mjs');
    const loadingTask = pdfjs.getDocument({
      data: new Uint8Array(buffer),
      useSystemFonts: true,
      disableFontFace: true,
      verbosity: 0,
    });
    const doc = await loadingTask.promise;
    const pages = [];
    for (let p = 1; p <= doc.numPages; p++) {
      const page = await doc.getPage(p);
      const content = await page.getTextContent();
      pages.push(content.items.map((item) => item.str || '').join(' '));
    }
    const pageCount = doc.numPages;
    await doc.destroy();
    return { text: pages.join('\n').trim(), pageCount, extractor: 'pdfjs-dist' };
  } catch {
    // Fallback heuristic if pdfjs-dist is unavailable in bare unit-test environment
    const raw = buffer.toString('latin1');
    const pageMatches = raw.match(/\/Type\s*\/Page\b(?!s)/g);
    const textTokens = [];
    const literalRegex = /\(([^()\\]{2,})\)/g;
    let m;
    while ((m = literalRegex.exec(raw)) !== null) {
      textTokens.push(m[1]);
    }
    return {
      text: textTokens.join(' ').trim(),
      pageCount: pageMatches ? pageMatches.length : 1,
      extractor: 'fallback-parser',
    };
  }
}

function normalizeKeywordList(keywords) {
  if (!keywords) return [];
  const list = Array.isArray(keywords)
    ? keywords
    : String(keywords)
        .split(/[,;\n]+/)
        .map((s) => s.trim());
  const seen = new Set();
  const out = [];
  for (const kw of list) {
    const clean = String(kw || '').trim();
    if (!clean) continue;
    const key = clean.toLowerCase();
    if (!seen.has(key)) {
      seen.add(key);
      out.push(clean);
    }
  }
  return out;
}

function evaluateHtmlAtsStructure(html) {
  const issues = [];
  let penalty = 0;

  const visibleText = stripHtmlToText(html);
  if (visibleText.length < 120) {
    issues.push({
      code: 'low_text_content',
      severity: 'critical',
      message: 'HTML contains very little visible text (< 120 chars).',
    });
    penalty += 35;
  }

  // Single-column layout check
  const hasLayoutTable = /<table\b/i.test(html);
  const hasMultiColGrid = /grid-template-columns\s*:\s*[^;]*(?:repeat\(\s*[2-9]|\S+\s+\S+)/i.test(html);
  const hasCssColumns = /column-count\s*:\s*[2-9]/i.test(html);
  const hasFlexRowColumns = /display\s*:\s*flex[\s\S]{0,180}(?:sidebar|left-col|right-col|column-left|column-right)/i.test(html);

  if (hasLayoutTable) {
    issues.push({
      code: 'table_layout',
      severity: 'warning',
      message: 'HTML uses <table> layout, which frequently breaks ATS reading order.',
    });
    penalty += 20;
  }
  if (hasMultiColGrid || hasCssColumns || hasFlexRowColumns) {
    issues.push({
      code: 'multi_column_layout',
      severity: 'warning',
      message: 'Multi-column CSS layout detected; prefer a clean single-column layout for ATS parsing.',
    });
    penalty += 20;
  }

  if (/<canvas\b/i.test(html) || /<svg\b[^>]*>[\s\S]*?<text\b/i.test(html)) {
    issues.push({
      code: 'non_extractable_graphics',
      severity: 'warning',
      message: 'Canvas or SVG text detected; ATS parsers may skip embedded graphic text.',
    });
    penalty += 15;
  }

  if (!/<meta[^>]+charset/i.test(html)) {
    issues.push({
      code: 'missing_charset',
      severity: 'info',
      message: 'Missing <meta charset="UTF-8"> declaration.',
    });
    penalty += 5;
  }

  const hasHeading = /<(?:h1|h2|div[^>]+class="[^"]*section-title)/i.test(html);
  if (!hasHeading) {
    issues.push({
      code: 'missing_headings',
      severity: 'warning',
      message: 'No clear section headings (h1/h2/section-title) found.',
    });
    penalty += 15;
  }

  const hasStandardSection = /(?:experience|work|skills|education|summary|опыт|навыки|образование|профиль)/i.test(visibleText);
  if (!hasStandardSection) {
    issues.push({
      code: 'missing_standard_sections',
      severity: 'warning',
      message: 'Standard ATS section headings (Experience, Skills, Education) were not detected.',
    });
    penalty += 15;
  }

  const hasContact = /(?:\b[\w.+-]+@[\w.-]+\.[a-z]{2,}\b|\+?\d[\d\s\-()]{7,})/i.test(visibleText);
  if (!hasContact) {
    issues.push({
      code: 'missing_contact',
      severity: 'info',
      message: 'No email or phone number detected in visible text.',
    });
    penalty += 5;
  }

  return { visibleText, issues, score: Math.max(0, 100 - penalty) };
}

export async function verifyAts({ html = '', pdfBase64 = '', keywords = [] } = {}) {
  if (!html && !pdfBase64) {
    throw new Error('At least one of html or pdfBase64 is required');
  }

  const normalizedKeywords = normalizeKeywordList(keywords);
  const issues = [];
  let score = 100;
  let combinedText = '';
  let pageCount = null;
  let engine = 'builtin-ats';

  if (html && String(html).trim()) {
    const struct = evaluateHtmlAtsStructure(html);
    combinedText += ` ${struct.visibleText}`;
    score = struct.score;
    issues.push(...struct.issues);

    // Enrich with career-ops verify-ats.mjs when available
    const careerOpsAts = await importCareerOpsModule('verify-ats.mjs');
    if (careerOpsAts && typeof careerOpsAts.auditAts === 'function') {
      try {
        const audit = careerOpsAts.auditAts(String(html), { keywords: normalizedKeywords });
        engine = 'career-ops+builtin';
        if (typeof audit?.score === 'number') {
          score = Math.min(score, Math.round(audit.score));
        }
        const seenMessages = new Set(issues.map((i) => i.code || i.message));
        for (const item of audit?.issues || []) {
          const key = item.code || item.id || item.message;
          if (!seenMessages.has(key)) {
            seenMessages.add(key);
            issues.push({
              code: item.code || item.id || 'career_ops_ats',
              severity: item.severity || 'warning',
              message: item.message || String(item),
            });
          }
        }
      } catch {
        // Keep built-in audit results
      }
    }
  }

  if (pdfBase64 && String(pdfBase64).trim()) {
    const pdfInfo = await extractPdfText(pdfBase64);
    pageCount = pdfInfo.pageCount;
    combinedText += ` ${pdfInfo.text}`;

    if (pdfInfo.text.length < 60) {
      issues.push({
        code: 'pdf_text_unreadable',
        severity: 'critical',
        message: 'PDF has very little extractable text; it may be rasterized or unreadable by ATS.',
      });
      score = Math.min(score, 30);
    }
    if (pdfInfo.pageCount > 2) {
      issues.push({
        code: 'pdf_too_many_pages',
        severity: 'info',
        message: `PDF spans ${pdfInfo.pageCount} pages; 1–2 pages is recommended for ATS resumes.`,
      });
      score = Math.max(0, score - 5);
    }
  }

  const haystack = combinedText.toLowerCase();
  const matchedKeywords = [];
  const missingKeywords = [];
  for (const kw of normalizedKeywords) {
    if (haystack.includes(kw.toLowerCase())) {
      matchedKeywords.push(kw);
    } else {
      missingKeywords.push(kw);
    }
  }

  const keywordCoverage = normalizedKeywords.length
    ? Number((matchedKeywords.length / normalizedKeywords.length).toFixed(4))
    : 1;

  const hasCritical = issues.some((i) => i.severity === 'critical');
  const clampedScore = Math.max(0, Math.min(100, Math.round(score)));
  const passed = clampedScore >= 70 && !hasCritical;

  return {
    score: clampedScore,
    passed,
    issues,
    matchedKeywords,
    missingKeywords,
    keywordCoverage,
    ...(pageCount !== null ? { pageCount } : {}),
    engine,
  };
}

const STOP_WORDS = new Set([
  'and', 'the', 'for', 'with', 'from', 'that', 'this', 'have', 'will', 'you', 'your',
  'our', 'are', 'not', 'to', 'of', 'in', 'on', 'or', 'a', 'an', 'be', 'as', 'is', 'at', 'by',
  'и', 'в', 'во', 'на', 'с', 'со', 'по', 'для', 'от', 'до', 'из', 'к', 'ко', 'о', 'об', 'у',
  'не', 'но', 'или', 'как', 'что', 'это', 'мы', 'вы', 'вас', 'наш', 'наша', 'при', 'за',
]);

export function tokenizeNormalized(text) {
  const matches = String(text ?? '')
    .toLowerCase()
    .match(/[\p{L}\p{N}+#./-]+/gu);
  const tokens = new Set();
  for (const raw of matches || []) {
    const clean = raw.replace(/^[./-]+|[./-]+$/g, '');
    if (!clean || clean.length < 2 || STOP_WORDS.has(clean)) continue;
    tokens.add(clean);
  }
  return tokens;
}

export function extractTrigrams(text) {
  const normalized = String(text ?? '')
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s]+/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  const trigrams = new Set();
  if (normalized.length < 3) {
    if (normalized) trigrams.add(normalized);
    return trigrams;
  }
  for (let i = 0; i <= normalized.length - 3; i++) {
    trigrams.add(normalized.slice(i, i + 3));
  }
  return trigrams;
}

function jaccardSets(a, b) {
  if (!a.size && !b.size) return 1;
  if (!a.size || !b.size) return 0;
  let intersection = 0;
  for (const item of a) {
    if (b.has(item)) intersection++;
  }
  return intersection / (a.size + b.size - intersection);
}

const SENIORITY_GROUPS = [
  { level: 0, re: /(?<![\p{L}\p{N}_])(?:intern|internship|стаж[её]р|trainee)(?![\p{L}\p{N}_])/iu },
  { level: 1, re: /(?<![\p{L}\p{N}_])(?:junior|джун|младш(?:ий|его))(?![\p{L}\p{N}_])/iu },
  { level: 2, re: /(?<![\p{L}\p{N}_])(?:middle|mid-level|мидд?л)(?![\p{L}\p{N}_])/iu },
  { level: 3, re: /(?<![\p{L}\p{N}_])(?:senior|сеньор|старш(?:ий|его))(?![\p{L}\p{N}_])/iu },
  { level: 4, re: /(?<![\p{L}\p{N}_])(?:staff|principal|lead|team\s*lead|tech\s*lead|ведущ(?:ий|его)|тимлид)(?![\p{L}\p{N}_])/iu },
];

function detectSeniorityMismatch(currentJd, previousJd) {
  const levelsOf = (txt) => {
    const found = [];
    for (const g of SENIORITY_GROUPS) {
      if (g.re.test(txt)) found.push(g.level);
    }
    return found;
  };
  const a = levelsOf(currentJd);
  const b = levelsOf(previousJd);
  if (!a.length || !b.length) return false;
  const maxA = Math.max(...a);
  const maxB = Math.max(...b);
  return Math.abs(maxA - maxB) >= 2;
}

export async function computeJdSimilarity({ currentJd, previousJd } = {}) {
  if (typeof currentJd !== 'string' || typeof previousJd !== 'string') {
    throw new Error('currentJd and previousJd strings are required');
  }

  let tokenSimilarity = jaccardSets(tokenizeNormalized(currentJd), tokenizeNormalized(previousJd));
  let hardLevelMismatch = detectSeniorityMismatch(currentJd, previousJd);
  let engine = 'builtin-token+trigram';

  const careerOpsSim = await importCareerOpsModule('jd-similarity.mjs');
  if (careerOpsSim && typeof careerOpsSim.jaccardSimilarity === 'function') {
    try {
      const coTokenSim = careerOpsSim.jaccardSimilarity(currentJd, previousJd);
      if (typeof coTokenSim === 'number' && !Number.isNaN(coTokenSim)) {
        tokenSimilarity = coTokenSim;
        engine = 'career-ops+trigram';
      }
      if (typeof careerOpsSim.hardMismatch === 'function' && careerOpsSim.hardMismatch(currentJd, previousJd)) {
        hardLevelMismatch = true;
      }
    } catch {
      // Fallback to built-in calculation
    }
  }

  const trigramSimilarity = jaccardSets(extractTrigrams(currentJd), extractTrigrams(previousJd));
  const combined = Number((tokenSimilarity * 0.65 + trigramSimilarity * 0.35).toFixed(4));

  let decision;
  if (hardLevelMismatch) {
    decision = 'regenerate';
  } else if (combined >= 0.7) {
    decision = 'reuse';
  } else if (combined >= 0.4) {
    decision = 'reuse-with-edits';
  } else {
    decision = 'regenerate';
  }

  return {
    similarity: combined,
    tokenSimilarity: Number(tokenSimilarity.toFixed(4)),
    trigramSimilarity: Number(trigramSimilarity.toFixed(4)),
    decision,
    seniorityMismatch: hardLevelMismatch,
    engine,
  };
}
