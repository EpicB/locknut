#!/bin/sh
# The definition of done, in order. Same commands CI runs.
#
#     ./scripts/ci.sh
#
# Stops at the first failure — a clippy error usually explains the test failure
# that would follow.
#
# `cargo test` includes an integration tier that needs Postgres and Redis: `docker
# compose up -d` brings both up, and TEST_DATABASE_URL / TEST_REDIS_URL (in .env,
# matching docker-compose.yml — remapped to 5433 / 6380 by docker-compose.override.yml
# on this machine) point the harness at them. CI stands the same two services up as
# service containers.
set -eu

cd "$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"

echo "==> cargo fmt --check"
cargo fmt --check

echo "==> cargo clippy --all-targets -- -D warnings"
cargo clippy --all-targets -- -D warnings

echo "==> cargo test"
cargo test

echo "==> cargo check --all-targets"
cargo check --all-targets

echo "==> all checks passed"
