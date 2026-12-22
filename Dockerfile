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
# image honest about what Chrome actually needs. build-essential is not
# optional: the native crate depends on ring, which compiles C/assembly
# at build time — the slim base has no C compiler and cargo build dies.
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git unzip build-essential pkg-config \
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
    && mkdir -p /opt/google \
    && mv /opt/chrome-linux64 /opt/google/chrome \
    && ln -s /opt/google/chrome/chrome /usr/local/bin/google-chrome \
    && actual="$(/opt/google/chrome/chrome --version)" \
    && echo "Chrome: ${actual}" \
    && [ "$(echo "${actual}" | awk '{print $NF}')" = "${CHROME_VERSION}" ] \
    || { echo "ERROR: Chrome version mismatch, expected ${CHROME_VERSION}"; exit 1; }

# The gate re-checks the pin at run time (scripts/check-chrome.sh):
# build-time correctness does not prove the binary still reports the
# pinned version when the gate actually runs.
ENV NEXUS_CHROME_PATH=/opt/google/chrome/chrome \
    NEXUS_EXPECTED_CHROME_VERSION=${CHROME_VERSION}

# Pinned Rust toolchain (matches rust-toolchain.toml). Installed under
# /usr/local, NOT /root: the gate runs as the non-root `gate` user, which
# cannot traverse /root — cargo there is cargo nowhere.
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH="/usr/local/cargo/bin:${PATH}"
RUN curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs \
      | sh -s -- -y --default-toolchain "${RUST_VERSION}" \
          --profile minimal --component rustfmt --component clippy \
    && chmod -R a+rX "${RUSTUP_HOME}" "${CARGO_HOME}"

WORKDIR /nexus
COPY . .

# Locked dependencies only; no lifecycle scripts from the network.
RUN npm ci --ignore-scripts \
    && (cd native && cargo build --release --locked)

# The gate: every suite, fail-closed. Worker tests refuse root by
# design, so the gate runs as a non-root user. Cargo home is handed to
# that user: cargo test needs to write registry/cache locks there.
RUN useradd --create-home gate \
    && chown -R gate:gate /nexus "${CARGO_HOME}" "${RUSTUP_HOME}"
# Tests that need an approved permission get a stand-in for the person. Its
# key exists only in this image; no real machine trusts it.
RUN NEXUS_DISPOSABLE_MACHINE=1 node scripts/test-approver.mjs init /home/gate/test-approver.pem gate
ENV NEXUS_TEST_APPROVER_KEY=/home/gate/test-approver.pem
USER gate
ENV HOME=/home/gate

CMD ["bash", "scripts/gate.sh"]
