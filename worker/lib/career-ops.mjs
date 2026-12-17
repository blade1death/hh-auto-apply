import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

export function getCareerOpsDir() {
  return process.env.CAREER_OPS_DIR || '/opt/career-ops';
}

export function isCareerOpsPresent() {
  const dir = getCareerOpsDir();
  return existsSync(join(dir, 'package.json')) && existsSync(join(dir, 'templates', 'cv-template.html'));
}

export function careerOpsPath(...segments) {
  return join(getCareerOpsDir(), ...segments);
}

export function hasCareerOpsFile(...segments) {
  return existsSync(careerOpsPath(...segments));
}

const moduleCache = new Map();

export async function importCareerOpsModule(relativePath) {
  const fullPath = careerOpsPath(relativePath);
  if (!existsSync(fullPath)) {
    return null;
  }
  if (moduleCache.has(fullPath)) {
    return moduleCache.get(fullPath);
  }
  try {
    const mod = await import(pathToFileURL(fullPath).href);
    moduleCache.set(fullPath, mod);
    return mod;
  } catch {
    return null;
  }
}

export async function runCareerOpsScript(relativePath, args = [], { cwd, env, timeoutMs = 60_000 } = {}) {
  const scriptPath = careerOpsPath(relativePath);
  if (!existsSync(scriptPath)) {
    throw new Error(`career-ops script not found: ${scriptPath}`);
  }
  const result = await execFileAsync(process.execPath, [scriptPath, ...args], {
    cwd: cwd || getCareerOpsDir(),
    env: {
      ...process.env,
      ...env,
    },
    timeout: timeoutMs,
    maxBuffer: 15 * 1024 * 1024,
  });
  return {
    stdout: result.stdout || '',
    stderr: result.stderr || '',
  };
}
