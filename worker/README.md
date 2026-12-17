# career-ops-worker

Node 22 + Playwright Chromium + Xvfb/noVNC microservice powering ATS CV PDF/LaTeX rendering, Fact Gate verification, ATS & JD similarity scoring, page extraction, liveness checks, global portal scanning (integrating [career-ops](https://github.com/career-ops-hq/career-ops)), and manual human CAPTCHA solving via noVNC.

## Ports

- **`3100`** (`WORKER_PORT`): HTTP JSON API
- **`6080`** (`NOVNC_PORT`): noVNC web client (`/vnc.html?autoconnect=true&resize=scale`) displaying virtual X11 display `:99`

## Endpoints

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/health` | Service health, Node version, `career-ops` availability, active noVNC CAPTCHA sessions |
| `POST` | `/pdf` | Build ATS HTML (`cvJson`, `cvMd`, or `html`) and render A4/Letter PDF via Playwright Chromium |
| `POST` | `/latex` | Generate escaped `.tex` source from `cvJson` |
| `POST` | `/verify-facts` | Fact Gate: verify numbers, percentages, multipliers, durations, and tech claims against `cvMd` + `articleDigestMd` |
| `POST` | `/verify-ats` | Check ATS parseability (HTML structure, single-column check, PDF text layer via `pdfjs-dist`, keyword coverage) |
| `POST` | `/jd-similarity` | Normalized token + character trigram similarity (`reuse` / `reuse-with-edits` / `regenerate`) |
| `POST` | `/liveness` | Check whether job URLs are still open or closed/archived/404 (HTTP + optional Playwright fallback) |
| `POST` | `/extract-page` | Render SPA/JS career pages with Playwright and extract `{ url, finalUrl, title, text, html }` |
| `POST` | `/scan-global` | Run `career-ops/scan.mjs --dry-run --json` in an isolated workspace with custom `portalsYaml` |
| `POST` | `/captcha/open` | Open a persistent Chromium profile on `DISPLAY=:99` (visible in noVNC) for **manual human** CAPTCHA solving |
| `POST` | `/captcha/finish` | Export updated Netscape `cookies.txt` from the open profile and close the browser session |
| `GET` | `/captcha/status` | List active noVNC CAPTCHA browser sessions |

## Manual CAPTCHA Workflow

`career-ops-worker` never auto-solves or bypasses CAPTCHAs. When an account hits a CAPTCHA or login challenge:

1. Call `POST /captcha/open` with `{ accountId, url, cookiesText }`.
2. Direct the user to noVNC (`http://<host>:6080/vnc.html?autoconnect=true&resize=scale`) to solve the challenge manually.
3. Once completed, call `POST /captcha/finish` with `{ accountId }` to receive fresh Netscape-formatted `cookiesText` and close the Chromium window.

## Local Tests & Docker Build

```bash
# Run unit tests (Node 22 built-in test runner)
node --test worker/tests/*.test.mjs

# Build & run container
docker build -t career-ops-worker ./worker
docker run -d --name career-ops-worker -p 3100:3100 -p 6080:6080 career-ops-worker

# Health & noVNC checks
curl -s http://127.0.0.1:3100/health
curl -sI http://127.0.0.1:6080/vnc.html
```
