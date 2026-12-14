FROM oven/bun:1.4.5-slim AS runtime
# Apply Debian security updates published after the base image. CI rebuilds this stage uncached.
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y --no-install-recommends \
 && rm -rf /var/lib/apt/lists/*
ARG VERSION=dev
LABEL org.opencontainers.image.title="pdfsign-bot" org.opencontainers.image.version="${VERSION}"
ENV PDFSIGN_BOT_VERSION=${VERSION}
WORKDIR /app
COPY package.json bun.lock ./
RUN bun install --frozen-lockfile --production
COPY src ./src
USER bun
CMD ["bun", "run", "src/index.ts"]
