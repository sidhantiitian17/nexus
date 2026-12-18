# Nexus clean-machine gate image.
#
# Purpose: a reproducible environment where the full test suite runs
# against a PINNED Chrome for Testing build, so "works on my machine"
# stops being an argument. The same image is used by GitHub Actions
# (.github/workflows/ci.yml) and can be run locally:
#
#   docker build -t nexus-gate .
#   docker run --rm nexus-gate            # full gate
#
# Chrome is pinned by version AND the build fails if the downloaded
# binary does not report exactly that version. Bump deliberately.

ARG CHROME_VERSION=159.0.8154.112
ARG NODE_VERSION=24
ARG RUST_VERSION=1.100.1

FROM node:${NODE_VERSION}-bookworm-slim AS base

ARG CHROME_VERSION
ARG RUST_VERSION

# Chrome runtime libraries + tools. --no-install-recommends keeps the
# image honest about what Chrome actually needs.
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl unzip \
      libnss3 libatk1.0-0 libatk-bridge2.0-0 libcups2 libdrm2 \
      libxkbcommon0 libxcomposite1 libxdamage1 libxfixes3 libxrandr2 \
      libgbm1 libasound2 libpango-1.0-0 libcairo2 libx11-6 libxcb1 \
      libxext6 libxi6 libxtst6 fonts-liberation \
    && rm -rf /var/lib/apt/lists/*

# Pinned Chrome for Testing (official Google distribution).
RUN curl -fsSL -o /tmp/chrome.zip \
      "https://storage.googleapis.com/chrome-for-testing-public/${CHROME_VERSION}/linux64/chrome-linux64.zip" \
    && unzip -q /tmp/chrome.zip -d /opt \
    && rm /tmp/chrome.zip \
    && ln -s /opt/chrome-linux64/chrome /usr/local/bin/google-chrome \
    && actual="$(/opt/chrome-linux64/chrome --version)" \
    && echo "Chrome: ${actual}" \
    && echo "${actual}" | grep -q "${CHROME_VERSION}" \
    || { echo "ERROR: Chrome version mismatch, expected ${CHROME_VERSION}"; exit 1; }

ENV NEXUS_CHROME_PATH=/opt/chrome-linux64/chrome

# Pinned Rust toolchain (matches rust-toolchain.toml).
RUN curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs \
      | sh -s -- -y --default-toolchain "${RUST_VERSION}" \
          --profile minimal --component rustfmt --component clippy
ENV PATH="/root/.cargo/bin:${PATH}"

WORKDIR /nexus
COPY . .

# Locked dependencies only; no lifecycle scripts from the network.
RUN npm ci --ignore-scripts \
    && (cd native && cargo build --release --locked)

# The gate: every suite, fail-closed. Worker tests refuse root by
# design, so the gate runs as a non-root user.
RUN useradd --create-home gate \
    && chown -R gate:gate /nexus
USER gate
ENV HOME=/home/gate

CMD ["bash", "scripts/gate.sh"]
