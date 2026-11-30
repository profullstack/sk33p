# sk33p cloud: Bun + Hono in front of the sk33p release binary.
# ubuntu:24.04 because the release binary is built on ubuntu-latest (glibc 2.39).
FROM oven/bun:1.4.4 AS bun

FROM ubuntu:24.04
ARG SK33P_VERSION=latest
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl util-linux zlib1g libstdc++6 \
 && rm -rf /var/lib/apt/lists/*
COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
RUN set -eu; \
    if [ "$SK33P_VERSION" = latest ]; then url=https://github.com/profullstack/sk33p/releases/latest/download/sk33p-linux-x86_64.tar.gz; \
    else url=https://github.com/profullstack/sk33p/releases/download/$SK33P_VERSION/sk33p-linux-x86_64.tar.gz; fi; \
    curl -fsSL "$url" | tar -xz -C /usr/local/bin sk33p && chmod 755 /usr/local/bin/sk33p && /usr/local/bin/sk33p --version
WORKDIR /app
COPY package.json bun.lock ./
RUN bun install --frozen-lockfile --production
COPY src ./src
# Checkouts can carry owner-only modes; the app runs as a non-root user.
RUN chmod -R a+rX /app && useradd --system --uid 10033 --home /data sk33p && mkdir -p /data && chown sk33p /data
USER sk33p
ENV PORT=8811 HOST=0.0.0.0 DATA_DIR=/data SK33P_BIN=/usr/local/bin/sk33p NODE_ENV=production
EXPOSE 8811
HEALTHCHECK --interval=30s --timeout=5s --retries=3 CMD curl -fsS http://127.0.0.1:8811/healthz || exit 1
CMD ["bun", "src/main.ts"]
