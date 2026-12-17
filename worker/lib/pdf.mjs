import { mkdtemp, readFile, rm, writeFile, mkdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { hasCareerOpsFile, runCareerOpsScript } from './career-ops.mjs';

export function escapeHtml(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function renderInlineMarkdownHtml(text) {
  const escaped = escapeHtml(text);
  return escaped
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
    .replace(/\*([^*]+)\*/g, '<em>$1</em>')
    .replace(/`([^`]+)`/g, '<code>$1</code>');
}

export function escapeLatex(value) {
  return String(value ?? '')
    .replace(/\\/g, '\\textbackslash{}')
    .replace(/&/g, '\\&')
    .replace(/%/g, '\\%')
    .replace(/\$/g, '\\$')
    .replace(/#/g, '\\#')
    .replace(/_/g, '\\_')
    .replace(/\{/g, '\\{')
    .replace(/\}/g, '\\}')
    .replace(/~/g, '\\textasciitilde{}')
    .replace(/\^/g, '\\textasciicircum{}');
}

function renderInlineMarkdownLatex(text) {
  const parts = String(text ?? '').split(/(\*\*[^*]+\*\*)/g);
  return parts
    .map((part) => {
      if (part.startsWith('**') && part.endsWith('**') && part.length > 4) {
        return `\\textbf{${escapeLatex(part.slice(2, -2))}}`;
      }
      return escapeLatex(part);
    })
    .join('');
}

function normalizeContactItems(cv) {
  const items = [];
  const header = cv.header || cv.contact || cv.personal || {};
  const email = cv.email || header.email;
  const phone = cv.phone || header.phone;
  const location = cv.location || header.location;
  const linkedin = cv.linkedin || header.linkedin;
  const github = cv.github || header.github;
  const website = cv.website || cv.portfolio || header.website || header.portfolio;
  const telegram = cv.telegram || header.telegram;

  if (location) items.push(escapeHtml(location));
  if (email) items.push(`<a href="mailto:${escapeHtml(email)}">${escapeHtml(email)}</a>`);
  if (phone) items.push(escapeHtml(phone));
  if (telegram) items.push(escapeHtml(telegram));
  if (linkedin) items.push(escapeHtml(linkedin));
  if (github) items.push(escapeHtml(github));
  if (website) items.push(escapeHtml(website));

  if (Array.isArray(cv.contacts)) {
    for (const entry of cv.contacts) {
      if (typeof entry === 'string' && entry.trim()) {
        items.push(escapeHtml(entry.trim()));
      } else if (entry && typeof entry === 'object' && entry.value) {
        items.push(escapeHtml(entry.label ? `${entry.label}: ${entry.value}` : entry.value));
      }
    }
  }
  return items;
}

function normalizeSkills(skills) {
  if (!skills) return [];
  if (typeof skills === 'string') {
    return [{ category: '', items: skills.split(/,\s*/).filter(Boolean) }];
  }
  if (Array.isArray(skills)) {
    if (skills.every((s) => typeof s === 'string')) {
      return [{ category: '', items: skills.filter(Boolean) }];
    }
    return skills
      .map((entry) => {
        if (typeof entry === 'string') return { category: '', items: [entry] };
        if (!entry || typeof entry !== 'object') return null;
        const rawItems = entry.items || entry.skills || entry.keywords || [];
        const items = Array.isArray(rawItems)
          ? rawItems.map(String).filter(Boolean)
          : String(rawItems).split(/,\s*/).filter(Boolean);
        return { category: entry.category || entry.name || entry.group || '', items };
      })
      .filter((g) => g && g.items.length > 0);
  }
  if (typeof skills === 'object') {
    return Object.entries(skills)
      .map(([category, rawItems]) => {
        const items = Array.isArray(rawItems)
          ? rawItems.map(String).filter(Boolean)
          : String(rawItems ?? '').split(/,\s*/).filter(Boolean);
        return { category, items };
      })
      .filter((g) => g.items.length > 0);
  }
  return [];
}

function normalizeExperience(cv) {
  const raw = cv.experience || cv.work || cv.jobs || [];
  if (!Array.isArray(raw)) return [];
  return raw
    .filter((item) => item && typeof item === 'object')
    .map((item) => ({
      role: item.role || item.title || item.position || '',
      company: item.company || item.employer || item.org || item.organization || '',
      period: item.period || item.dates || [item.startDate, item.endDate].filter(Boolean).join(' – '),
      location: item.location || '',
      summary: item.summary || item.description || '',
      bullets: Array.isArray(item.bullets)
        ? item.bullets.map(String).filter(Boolean)
        : Array.isArray(item.highlights)
          ? item.highlights.map(String).filter(Boolean)
          : [],
    }))
    .filter((e) => e.role || e.company || e.bullets.length > 0);
}

function normalizeProjects(cv) {
  const raw = cv.projects || [];
  if (!Array.isArray(raw)) return [];
  return raw
    .filter((item) => item && typeof item === 'object')
    .map((item) => ({
      name: item.name || item.title || '',
      role: item.role || item.subtitle || '',
      period: item.period || item.dates || '',
      tech: Array.isArray(item.tech) ? item.tech.join(', ') : (item.tech || item.stack || ''),
      description: item.description || item.summary || '',
      bullets: Array.isArray(item.bullets) ? item.bullets.map(String).filter(Boolean) : [],
    }))
    .filter((p) => p.name || p.description || p.bullets.length > 0);
}

function normalizeEducation(cv) {
  const raw = cv.education || [];
  if (!Array.isArray(raw)) return [];
  return raw
    .filter((item) => item && typeof item === 'object')
    .map((item) => ({
      title: item.title || item.degree || item.program || '',
      org: item.org || item.institution || item.school || item.university || '',
      period: item.period || item.dates || item.year || '',
      details: item.details || item.honors || item.gpa || '',
    }))
    .filter((e) => e.title || e.org);
}

function normalizeCertifications(cv) {
  const raw = cv.certifications || cv.awards || [];
  if (!Array.isArray(raw)) return [];
  return raw
    .map((item) => {
      if (typeof item === 'string') return { title: item, issuer: '', year: '' };
      if (!item || typeof item !== 'object') return null;
      return {
        title: item.title || item.name || '',
        issuer: item.issuer || item.org || item.organization || '',
        year: item.year || item.date || item.period || '',
      };
    })
    .filter((c) => c && c.title);
}

function markdownToSimpleHtmlBody(md) {
  const lines = String(md || '').split(/\r?\n/);
  const out = [];
  let inList = false;

  const closeList = () => {
    if (inList) {
      out.push('</ul>');
      inList = false;
    }
  };

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) {
      closeList();
      continue;
    }
    if (line.startsWith('# ')) {
      closeList();
      out.push(`<h1>${renderInlineMarkdownHtml(line.slice(2).trim())}</h1>`);
    } else if (line.startsWith('## ')) {
      closeList();
      out.push(`<h2>${renderInlineMarkdownHtml(line.slice(3).trim())}</h2>`);
    } else if (line.startsWith('### ')) {
      closeList();
      out.push(`<h3>${renderInlineMarkdownHtml(line.slice(4).trim())}</h3>`);
    } else if (/^[-*•]\s+/.test(line)) {
      if (!inList) {
        out.push('<ul>');
        inList = true;
      }
      out.push(`<li>${renderInlineMarkdownHtml(line.replace(/^[-*•]\s+/, ''))}</li>`);
    } else {
      closeList();
      out.push(`<p>${renderInlineMarkdownHtml(line)}</p>`);
    }
  }
  closeList();
  return out.join('\n');
}

const ATS_CSS = `
  @page { size: A4; margin: 14mm 15mm; }
  * { box-sizing: border-box; }
  html, body {
    margin: 0;
    padding: 0;
    font-family: 'Liberation Sans', 'DejaVu Sans', Arial, Helvetica, sans-serif;
    font-size: 10.5pt;
    line-height: 1.4;
    color: #111827;
    background: #ffffff;
  }
  .cv-container {
    max-width: 100%;
    margin: 0 auto;
  }
  .header {
    border-bottom: 1.5px solid #1f2937;
    padding-bottom: 8px;
    margin-bottom: 12px;
  }
  h1 {
    margin: 0 0 4px 0;
    font-size: 20pt;
    font-weight: 700;
    letter-spacing: -0.2px;
    color: #0f172a;
  }
  .headline {
    font-size: 11.5pt;
    font-weight: 600;
    color: #334155;
    margin: 0 0 6px 0;
  }
  .contact-row {
    font-size: 9.5pt;
    color: #374151;
    line-height: 1.35;
  }
  .contact-row a {
    color: #1d4ed8;
    text-decoration: none;
  }
  .section {
    margin-bottom: 12px;
  }
  .section-title, h2 {
    font-size: 11pt;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.5px;
    color: #0f172a;
    border-bottom: 1px solid #cbd5e1;
    padding-bottom: 2px;
    margin: 0 0 8px 0;
  }
  .entry {
    margin-bottom: 9px;
    page-break-inside: avoid;
  }
  .entry-header {
    margin-bottom: 2px;
  }
  .entry-role {
    font-weight: 700;
    color: #0f172a;
  }
  .entry-company {
    font-weight: 600;
    color: #1f2937;
  }
  .entry-meta {
    font-size: 9.5pt;
    color: #4b5563;
  }
  p {
    margin: 0 0 6px 0;
  }
  ul {
    margin: 4px 0 6px 18px;
    padding: 0;
  }
  li {
    margin-bottom: 3px;
  }
  .skill-line {
    margin-bottom: 4px;
  }
`;

export function buildFallbackAtsHtml({ cvJson, cvMd }) {
  if (!cvJson && cvMd) {
    const body = markdownToSimpleHtmlBody(cvMd);
    return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <title>Curriculum Vitae</title>
  <style>${ATS_CSS}</style>
</head>
<body>
  <main class="cv-container">
    ${body}
  </main>
</body>
</html>`;
  }

  const cv = cvJson && typeof cvJson === 'object' ? cvJson : {};
  const header = cv.header || cv.personal || {};
  const lang = cv.lang || cv.language || 'en';
  const name = cv.name || cv.fullName || header.name || header.fullName || 'Candidate';
  const headline = cv.headline || cv.title || cv.targetRole || header.headline || header.title || '';
  const summary = cv.summary || cv.profile || cv.about || '';
  const contacts = normalizeContactItems(cv);
  const experience = normalizeExperience(cv);
  const projects = normalizeProjects(cv);
  const skills = normalizeSkills(cv.skills || cv.competencies);
  const education = normalizeEducation(cv);
  const certifications = normalizeCertifications(cv);
  const languages = Array.isArray(cv.languages) ? cv.languages : [];

  const isRu = String(lang).toLowerCase().startsWith('ru');
  const labels = {
    summary: isRu ? 'Профиль' : 'Professional Summary',
    experience: isRu ? 'Опыт работы' : 'Work Experience',
    projects: isRu ? 'Проекты' : 'Projects',
    skills: isRu ? 'Навыки' : 'Skills',
    education: isRu ? 'Образование' : 'Education',
    certifications: isRu ? 'Сертификаты и награды' : 'Certifications & Awards',
    languages: isRu ? 'Языки' : 'Languages',
  };

  const sections = [];

  if (summary) {
    sections.push(`
    <section class="section">
      <h2 class="section-title">${labels.summary}</h2>
      <p>${renderInlineMarkdownHtml(summary)}</p>
    </section>`);
  }

  if (experience.length > 0) {
    const itemsHtml = experience
      .map((item) => {
        const metaParts = [item.period, item.location].filter(Boolean).map(escapeHtml);
        const bulletsHtml = item.bullets.length
          ? `<ul>${item.bullets.map((b) => `<li>${renderInlineMarkdownHtml(b)}</li>`).join('')}</ul>`
          : '';
        return `
      <div class="entry">
        <div class="entry-header">
          <span class="entry-role">${escapeHtml(item.role)}</span>${item.company ? ` — <span class="entry-company">${escapeHtml(item.company)}</span>` : ''}
          ${metaParts.length ? `<div class="entry-meta">${metaParts.join(' | ')}</div>` : ''}
        </div>
        ${item.summary ? `<p>${renderInlineMarkdownHtml(item.summary)}</p>` : ''}
        ${bulletsHtml}
      </div>`;
      })
      .join('\n');

    sections.push(`
    <section class="section">
      <h2 class="section-title">${labels.experience}</h2>
      ${itemsHtml}
    </section>`);
  }

  if (projects.length > 0) {
    const itemsHtml = projects
      .map((item) => {
        const metaParts = [item.role, item.period, item.tech].filter(Boolean).map(escapeHtml);
        const bulletsHtml = item.bullets.length
          ? `<ul>${item.bullets.map((b) => `<li>${renderInlineMarkdownHtml(b)}</li>`).join('')}</ul>`
          : '';
        return `
      <div class="entry">
        <div class="entry-header">
          <span class="entry-role">${escapeHtml(item.name)}</span>
          ${metaParts.length ? `<div class="entry-meta">${metaParts.join(' | ')}</div>` : ''}
        </div>
        ${item.description ? `<p>${renderInlineMarkdownHtml(item.description)}</p>` : ''}
        ${bulletsHtml}
      </div>`;
      })
      .join('\n');

    sections.push(`
    <section class="section">
      <h2 class="section-title">${labels.projects}</h2>
      ${itemsHtml}
    </section>`);
  }

  if (skills.length > 0) {
    const itemsHtml = skills
      .map((group) => {
        const prefix = group.category ? `<strong>${escapeHtml(group.category)}:</strong> ` : '';
        return `<p class="skill-line">${prefix}${escapeHtml(group.items.join(', '))}</p>`;
      })
      .join('\n');

    sections.push(`
    <section class="section">
      <h2 class="section-title">${labels.skills}</h2>
      ${itemsHtml}
    </section>`);
  }

  if (education.length > 0) {
    const itemsHtml = education
      .map((item) => {
        const metaParts = [item.org, item.period].filter(Boolean).map(escapeHtml);
        return `
      <div class="entry">
        <div class="entry-header">
          <span class="entry-role">${escapeHtml(item.title)}</span>
          ${metaParts.length ? `<div class="entry-meta">${metaParts.join(' | ')}</div>` : ''}
        </div>
        ${item.details ? `<p>${renderInlineMarkdownHtml(item.details)}</p>` : ''}
      </div>`;
      })
      .join('\n');

    sections.push(`
    <section class="section">
      <h2 class="section-title">${labels.education}</h2>
      ${itemsHtml}
    </section>`);
  }

  if (certifications.length > 0) {
    const itemsHtml = certifications
      .map((item) => {
        const parts = [item.title, item.issuer, item.year].filter(Boolean).map(escapeHtml);
        return `<li>${parts.join(' — ')}</li>`;
      })
      .join('\n');
    sections.push(`
    <section class="section">
      <h2 class="section-title">${labels.certifications}</h2>
      <ul>${itemsHtml}</ul>
    </section>`);
  }

  if (languages.length > 0) {
    const text = languages
      .map((l) => (typeof l === 'string' ? l : [l.language || l.name, l.level || l.proficiency].filter(Boolean).join(' — ')))
      .filter(Boolean)
      .join(', ');
    if (text) {
      sections.push(`
    <section class="section">
      <h2 class="section-title">${labels.languages}</h2>
      <p>${escapeHtml(text)}</p>
    </section>`);
    }
  }

  return `<!DOCTYPE html>
<html lang="${escapeHtml(lang)}">
<head>
  <meta charset="UTF-8">
  <title>${escapeHtml(name)} — CV</title>
  <style>${ATS_CSS}</style>
</head>
<body>
  <main class="cv-container">
    <div class="header">
      <h1>${escapeHtml(name)}</h1>
      ${headline ? `<div class="headline">${escapeHtml(headline)}</div>` : ''}
      ${contacts.length ? `<div class="contact-row">${contacts.join(' | ')}</div>` : ''}
    </div>
    ${sections.join('\n')}
  </main>
</body>
</html>`;
}

function normalizeUrlField(val) {
  if (!val) return undefined;
  if (typeof val === 'object' && val.url) return val;
  const str = String(val).trim();
  if (!str) return undefined;
  const url = /^https?:\/\//i.test(str) ? str : `https://${str}`;
  return { url, display: str.replace(/^https?:\/\//i, '') };
}

function adaptToCareerOpsPayload(cvJson, format = 'a4') {
  if (!cvJson || typeof cvJson !== 'object') return cvJson;
  const header = cvJson.candidate || cvJson.header || cvJson.contact || cvJson.personal || {};
  const candidate = {
    ...(typeof cvJson.candidate === 'object' && cvJson.candidate ? cvJson.candidate : {}),
  };

  const name = candidate.name || cvJson.name || cvJson.fullName || header.name || header.fullName;
  const email = candidate.email || cvJson.email || header.email;
  const phone = candidate.phone || cvJson.phone || header.phone;
  const location = candidate.location || cvJson.location || header.location;
  const linkedin = normalizeUrlField(candidate.linkedin || cvJson.linkedin || header.linkedin);
  const github = normalizeUrlField(candidate.github || cvJson.github || header.github);
  const portfolio = normalizeUrlField(
    candidate.portfolio || cvJson.portfolio || cvJson.website || header.portfolio || header.website,
  );

  if (name) candidate.name = name;
  if (email) candidate.email = email;
  if (phone) candidate.phone = phone;
  if (location) candidate.location = location;
  if (linkedin) candidate.linkedin = linkedin;
  if (github) candidate.github = github;
  if (portfolio) candidate.portfolio = portfolio;

  const adapted = {
    lang: cvJson.lang || cvJson.language || 'en',
    page_format: cvJson.page_format || String(format || 'a4').toLowerCase(),
    candidate,
  };

  const headline = cvJson.title || cvJson.headline || cvJson.targetRole || header.headline || header.title;
  if (headline) adapted.title = headline;
  if (cvJson.summary || cvJson.profile) adapted.summary = cvJson.summary || cvJson.profile;
  if (Array.isArray(cvJson.competencies)) adapted.competencies = cvJson.competencies;

  const experience = normalizeExperience(cvJson);
  if (experience.length > 0) {
    adapted.experience = experience.map((item) => ({
      company: item.company || 'Company',
      role: item.role || 'Engineer',
      ...(item.location ? { location: item.location } : {}),
      ...(item.period ? { dates: item.period } : {}),
      ...(item.summary ? { context: item.summary } : {}),
      ...(item.bullets.length ? { bullets: item.bullets } : {}),
    }));
  }

  const projects = normalizeProjects(cvJson);
  if (projects.length > 0) {
    adapted.projects = projects.map((p) => ({
      name: p.name,
      ...(p.tech ? { tech: p.tech } : {}),
      ...(p.description ? { description: p.description } : {}),
      ...(p.bullets.length ? { bullets: p.bullets } : {}),
    }));
  }

  const education = normalizeEducation(cvJson);
  if (education.length > 0) {
    adapted.education = education.map((e) => ({
      title: e.title,
      org: e.org,
      ...(e.period ? { year: String(e.period) } : {}),
      ...(e.details ? { description: e.details } : {}),
    }));
  }

  const skills = normalizeSkills(cvJson.skills);
  if (skills.length > 0) {
    adapted.skills = skills.map((g) => ({
      ...(g.category ? { category: g.category } : {}),
      items: g.items,
    }));
  }

  const certifications = normalizeCertifications(cvJson);
  if (certifications.length > 0) {
    adapted.certifications = certifications.map((c) => ({
      title: c.title,
      ...(c.issuer ? { org: c.issuer } : {}),
      ...(c.year ? { year: String(c.year) } : {}),
    }));
  }

  return adapted;
}

export async function buildCvHtml({ cvJson, cvMd, html, format } = {}) {
  if (typeof html === 'string' && html.trim()) {
    return { html, generator: 'raw-html' };
  }

  if (cvJson && typeof cvJson === 'object' && hasCareerOpsFile('build-cv-html.mjs')) {
    const workDir = await mkdtemp(join(tmpdir(), 'career-ops-html-'));
    try {
      const inputPath = join(workDir, 'cv.json');
      const outputPath = join(workDir, 'cv.html');
      const payload = adaptToCareerOpsPayload(cvJson, format);
      await writeFile(inputPath, JSON.stringify(payload, null, 2), 'utf-8');
      await runCareerOpsScript('build-cv-html.mjs', [inputPath, outputPath], {
        env: { CAREER_OPS_ROOT: workDir },
        timeoutMs: 20_000,
      });
      const builtHtml = await readFile(outputPath, 'utf-8');
      if (builtHtml.trim()) {
        return { html: builtHtml, generator: 'career-ops' };
      }
    } catch {
      // Schema may differ from career-ops strict payload; fall back cleanly to built-in ATS template.
    } finally {
      await rm(workDir, { recursive: true, force: true }).catch(() => {});
    }
  }

  return {
    html: buildFallbackAtsHtml({ cvJson, cvMd }),
    generator: 'builtin-ats-fallback',
  };
}

export function buildFallbackLatex(cvJson) {
  const cv = cvJson && typeof cvJson === 'object' ? cvJson : {};
  const header = cv.header || cv.personal || {};
  const name = cv.name || cv.fullName || header.name || header.fullName || 'Candidate';
  const headline = cv.headline || cv.title || cv.targetRole || header.headline || '';
  const summary = cv.summary || cv.profile || '';
  const contacts = [
    cv.location || header.location,
    cv.email || header.email,
    cv.phone || header.phone,
    cv.linkedin || header.linkedin,
    cv.github || header.github,
    cv.website || header.website,
  ].filter(Boolean);

  const experience = normalizeExperience(cv);
  const projects = normalizeProjects(cv);
  const skills = normalizeSkills(cv.skills || cv.competencies);
  const education = normalizeEducation(cv);
  const certifications = normalizeCertifications(cv);

  const lines = [
    '\\documentclass[11pt,a4paper]{article}',
    '\\usepackage[utf8]{inputenc}',
    '\\usepackage[T1,T2A]{fontenc}',
    '\\usepackage[margin=1.5cm]{geometry}',
    '\\usepackage{enumitem}',
    '\\usepackage[hidelinks]{hyperref}',
    '\\pagestyle{empty}',
    '\\setlength{\\parindent}{0pt}',
    '\\setlist[itemize]{leftmargin=1.4em, itemsep=2pt, topsep=3pt}',
    '',
    '\\begin{document}',
    '',
    `{\\LARGE \\textbf{${escapeLatex(name)}}} \\\\`,
  ];

  if (headline) {
    lines.push(`{\\large ${escapeLatex(headline)}} \\\\`);
  }
  if (contacts.length > 0) {
    lines.push(`{\\small ${contacts.map(escapeLatex).join(' \\textbar{} ')}} \\\\`);
  }
  lines.push('\\vspace{4pt}\\hrule\\vspace{8pt}');

  if (summary) {
    lines.push('');
    lines.push('\\section*{Summary}');
    lines.push(renderInlineMarkdownLatex(summary));
  }

  if (experience.length > 0) {
    lines.push('');
    lines.push('\\section*{Experience}');
    for (const item of experience) {
      const titleLine = [
        item.role ? `\\textbf{${escapeLatex(item.role)}}` : '',
        item.company ? escapeLatex(item.company) : '',
      ]
        .filter(Boolean)
        .join(' --- ');
      const meta = [item.period, item.location].filter(Boolean).map(escapeLatex).join(' | ');
      lines.push(`${titleLine}${meta ? ` \\hfill {\\small ${meta}}` : ''} \\\\`);
      if (item.summary) {
        lines.push(`${renderInlineMarkdownLatex(item.summary)} \\\\`);
      }
      if (item.bullets.length > 0) {
        lines.push('\\begin{itemize}');
        for (const bullet of item.bullets) {
          lines.push(`  \\item ${renderInlineMarkdownLatex(bullet)}`);
        }
        lines.push('\\end{itemize}');
      }
      lines.push('\\vspace{4pt}');
    }
  }

  if (projects.length > 0) {
    lines.push('');
    lines.push('\\section*{Projects}');
    for (const item of projects) {
      const meta = [item.role, item.period, item.tech].filter(Boolean).map(escapeLatex).join(' | ');
      lines.push(`\\textbf{${escapeLatex(item.name)}}${meta ? ` \\hfill {\\small ${meta}}` : ''} \\\\`);
      if (item.description) {
        lines.push(`${renderInlineMarkdownLatex(item.description)} \\\\`);
      }
      if (item.bullets.length > 0) {
        lines.push('\\begin{itemize}');
        for (const bullet of item.bullets) {
          lines.push(`  \\item ${renderInlineMarkdownLatex(bullet)}`);
        }
        lines.push('\\end{itemize}');
      }
      lines.push('\\vspace{4pt}');
    }
  }

  if (skills.length > 0) {
    lines.push('');
    lines.push('\\section*{Skills}');
    for (const group of skills) {
      const prefix = group.category ? `\\textbf{${escapeLatex(group.category)}}: ` : '';
      lines.push(`${prefix}${escapeLatex(group.items.join(', '))} \\\\`);
    }
  }

  if (education.length > 0) {
    lines.push('');
    lines.push('\\section*{Education}');
    for (const item of education) {
      const meta = [item.org, item.period].filter(Boolean).map(escapeLatex).join(' | ');
      lines.push(`\\textbf{${escapeLatex(item.title)}}${meta ? ` \\hfill {\\small ${meta}}` : ''} \\\\`);
      if (item.details) {
        lines.push(`${renderInlineMarkdownLatex(item.details)} \\\\`);
      }
    }
  }

  if (certifications.length > 0) {
    lines.push('');
    lines.push('\\section*{Certifications \\& Awards}');
    lines.push('\\begin{itemize}');
    for (const item of certifications) {
      const parts = [item.title, item.issuer, item.year].filter(Boolean).map(escapeLatex);
      lines.push(`  \\item ${parts.join(' --- ')}`);
    }
    lines.push('\\end{itemize}');
  }

  lines.push('');
  lines.push('\\end{document}');
  return `${lines.join('\n')}\n`;
}

export async function buildCvLatex({ cvJson } = {}) {
  if (!cvJson || typeof cvJson !== 'object') {
    throw new Error('cvJson object is required');
  }

  if (hasCareerOpsFile('build-cv-latex.mjs')) {
    const workDir = await mkdtemp(join(tmpdir(), 'career-ops-tex-'));
    try {
      const inputPath = join(workDir, 'cv.json');
      const outputPath = join(workDir, 'cv.tex');
      const payload = adaptToCareerOpsPayload(cvJson, 'a4');
      await writeFile(inputPath, JSON.stringify(payload, null, 2), 'utf-8');
      await runCareerOpsScript('build-cv-latex.mjs', [inputPath, outputPath], {
        env: { CAREER_OPS_ROOT: workDir },
        timeoutMs: 20_000,
      });
      const tex = await readFile(outputPath, 'utf-8');
      if (tex.trim()) {
        return { ok: true, tex, generator: 'career-ops' };
      }
    } catch {
      // Fall back cleanly if payload schema differs from career-ops strict schema.
    } finally {
      await rm(workDir, { recursive: true, force: true }).catch(() => {});
    }
  }

  return {
    ok: true,
    tex: buildFallbackLatex(cvJson),
    generator: 'builtin-latex-fallback',
  };
}

export async function countPdfPages(pdfBuffer) {
  try {
    const pdfjs = await import('pdfjs-dist/legacy/build/pdf.mjs');
    const loadingTask = pdfjs.getDocument({
      data: new Uint8Array(pdfBuffer),
      useSystemFonts: true,
      disableFontFace: true,
      verbosity: 0,
    });
    const doc = await loadingTask.promise;
    const count = doc.numPages;
    await doc.destroy();
    return count;
  } catch {
    const raw = pdfBuffer.toString('latin1');
    const matches = raw.match(/\/Type\s*\/Page\b(?!s)/g);
    return matches ? matches.length : 1;
  }
}

function resolveSafeSavePath({ savePath, outputName }) {
  const baseDir = resolve(process.env.PDF_OUTPUT_DIR || '/data/pdfs');
  if (savePath) {
    const resolved = resolve(baseDir, savePath);
    if (!resolved.startsWith(baseDir)) {
      throw new Error('savePath must resolve inside PDF_OUTPUT_DIR');
    }
    return resolved;
  }
  if (outputName) {
    const safeName = basename(String(outputName)).replace(/[^a-zA-Z0-9._-]/g, '_');
    const finalName = safeName.endsWith('.pdf') ? safeName : `${safeName}.pdf`;
    return join(baseDir, finalName);
  }
  return null;
}

export async function renderPdf({ cvJson, cvMd, html, outputName, format = 'A4', savePath, saveToDisk = false } = {}) {
  if (!cvJson && !cvMd && !html) {
    throw new Error('One of cvJson, cvMd, or html is required');
  }

  const built = await buildCvHtml({ cvJson, cvMd, html, format });
  const { chromium } = await import('playwright');

  const browser = await chromium.launch({
    headless: true,
    args: ['--no-sandbox', '--disable-setuid-sandbox', '--disable-dev-shm-usage'],
  });

  try {
    const page = await browser.newPage();
    await page.setContent(built.html, { waitUntil: 'load', timeout: 30_000 });
    await page.emulateMedia({ media: 'print' });

    const pdfFormat = String(format || 'A4').toLowerCase() === 'letter' ? 'Letter' : 'A4';
    const pdfBuffer = await page.pdf({
      format: pdfFormat,
      printBackground: true,
      preferCSSPageSize: true,
      margin: {
        top: '12mm',
        right: '14mm',
        bottom: '12mm',
        left: '14mm',
      },
    });

    const pageCount = await countPdfPages(pdfBuffer);
    let savedPath = null;

    if (savePath || saveToDisk) {
      const target = resolveSafeSavePath({ savePath, outputName: outputName || 'cv.pdf' });
      if (target) {
        await mkdir(resolve(target, '..'), { recursive: true });
        await writeFile(target, pdfBuffer);
        savedPath = target;
      }
    }

    return {
      ok: true,
      pdfBase64: pdfBuffer.toString('base64'),
      pageCount,
      html: built.html,
      generator: built.generator,
      ...(savedPath ? { savedPath } : {}),
    };
  } finally {
    await browser.close().catch(() => {});
  }
}
