#!/bin/sh
# Run the backend locally: Postgres + Redis up, migrations applied, server started.
#
#     ./dev.sh
#
# Reads .env (via dotenvy in main.rs) — copy .env.example first.
set -eu

cd "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"

echo "==> docker compose up -d --wait"
docker compose up -d --wait

echo "==> cargo run -- migrate up"
cargo run -- migrate up

echo "==> cargo run"
exec cargo run
