FROM lukemathwalker/cargo-chef:0.1.78-rust-1.100-alpine3.25 AS chef

WORKDIR /app

# Keep compiler output coloured in the CI build log.
ENV CARGO_TERM_COLOR=always

# Install build dependencies (required for the crates)
RUN apk add --no-cache musl-dev clang lld

### Step 1 - Plan
FROM chef AS planner

# Copy manifests only (changes rarely)
COPY Cargo.toml Cargo.lock ./

# Create minimal src stub for cargo to understand package structure
RUN mkdir -p src && echo "fn main() {}" > src/main.rs

# Generate the recipe (dependency graph)
RUN cargo chef prepare --recipe-path recipe.json

### Step 2 - Build
FROM chef AS builder

# Copy the recipe from planner
COPY --from=planner /app/recipe.json ./recipe.json

# Cook dependencies only (this layer is cached by buildx)
# The sources are empty stubs here, so cargo would report every dependency
# as unused. The application build below still reports warnings.
RUN CARGO_BUILD_WARNINGS=allow cargo chef cook --release --locked --recipe-path recipe.json

# Copy source code and required assets for compile-time includes
COPY src ./src
COPY Cargo.toml Cargo.lock ./
COPY templates ./templates
COPY migrations ./migrations
COPY config ./config
COPY static ./static
COPY package.json package-lock.json ./

# Compile Tailwind CSS so the image always ships the freshest dist.css. Node
# is needed only here, so the planner and the cooked dependency layer skip it.
RUN apk add --no-cache nodejs npm && npm ci && FORCE_COLOR=1 npm run build:css

# Build the application
RUN cargo build --release --locked

### Step 3 - Run
FROM alpine:3.25 AS runtime
WORKDIR /app

# Copy the binary. Templates and migrations are compiled into it.
COPY --from=builder /app/target/release/rustroid-sentinel /usr/local/bin/rustroid-sentinel

# Config and static files are read from the working directory at run time.
COPY config /app/config
COPY --from=builder /app/static /app/static

# Create non-root user
# The pipeline writes its NDJSON files under data/ in the working directory.
RUN adduser -D sentinel && mkdir -p /app/data && chown sentinel /app/data
USER sentinel

# Environment
ENV RUST_LOG=warn
ENV RUN_ENV=production

# Expose port
EXPOSE 8000

# Healthcheck
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
  CMD wget --no-verbose --tries=1 --spider http://localhost:8000/api/health || exit 1

# Entrypoint
ENTRYPOINT ["rustroid-sentinel"]
CMD ["serve"]
