FROM node:22-bookworm

ENV DEBIAN_FRONTEND=noninteractive \
    NODE_ENV=production \
    WORKER_PORT=3100 \
    NOVNC_PORT=6080 \
    DISPLAY=:99 \
    CAREER_OPS_DIR=/opt/career-ops \
    PROFILES_DIR=/data/profiles \
    PDF_OUTPUT_DIR=/data/pdfs \
    PLAYWRIGHT_BROWSERS_PATH=/ms-playwright

# Install Xvfb, VNC, noVNC, fluxbox, fonts (Latin + Cyrillic), and utility tools
RUN apt-get update && apt-get install -y --no-install-recommends \
      xvfb \
      x11vnc \
      novnc \
      websockify \
      fluxbox \
      git \
      curl \
      ca-certificates \
      fonts-liberation \
      fonts-dejavu-core \
      fonts-noto-core \
      tini \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*

# Verify Node.js >= 22
RUN node -e "const major = Number(process.versions.node.split('.')[0]); if (major < 22) { throw new Error('Node >= 22 required, got ' + process.version); }"

# Clone career-ops upstream utilities & templates into /opt/career-ops
ARG CAREER_OPS_REPO=https://github.com/career-ops-hq/career-ops.git
RUN git clone --depth 1 "${CAREER_OPS_REPO}" /opt/career-ops \
    && cd /opt/career-ops \
    && PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm install --omit=dev --no-audit --no-fund --ignore-scripts

WORKDIR /app

COPY package.json ./
RUN npm install --omit=dev --no-audit --no-fund \
    && npx playwright install --with-deps chromium

# Link worker's node_modules Playwright into /opt/career-ops if needed for scripts invoked directly
COPY entrypoint.sh server.mjs ./
COPY lib ./lib

RUN chmod +x /app/entrypoint.sh \
    && mkdir -p /data/profiles /data/pdfs

EXPOSE 3100 6080

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:${WORKER_PORT}/health || exit 1

ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["/app/entrypoint.sh"]
