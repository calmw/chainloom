#!/usr/bin/env bash
# 供 pre-push.sh 与 check.sh 共用的检查步骤。不要直接执行。

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BACKEND="$ROOT/backend"
FRONTEND="$ROOT/frontend"
TEST_COMPOSE="$ROOT/deploy/test-postgres.yaml"

# sync.py 与 migrate 固定使用 backend/target/debug/chainloom。
export CARGO_TARGET_DIR="$BACKEND/target"

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

QUIET="${QUIET:-0}"
FIX_FMT="${FIX_FMT:-0}"
OWNED_TEST_DB=0
# 不要读取业务库的 CHAINLOOM_PG_PORT（本机默认 55432）。
TEST_PG_PORT="${CHAINLOOM_TEST_PG_PORT:-55467}"
TEST_PG_PASSWORD="${CHAINLOOM_TEST_PG_PASSWORD:-test}"
TEST_PG_USER="chainloom"
TEST_DB_NAME="chainloom_check"

STEP_START=0

die() {
  echo -e "${RED}$*${NC}" >&2
  exit 1
}

step_begin() {
  STEP_START=$(date +%s)
  if [[ "$QUIET" -eq 0 ]]; then
    echo ""
    echo -e "${YELLOW}==>${NC} $1"
  fi
}

step_ok() {
  if [[ "$QUIET" -eq 0 ]]; then
    local elapsed=$(( $(date +%s) - STEP_START ))
    echo -e "${GREEN}OK${NC} ($elapsed s) $1"
  fi
}

run_backend() {
  (cd "$BACKEND" && "$@")
}

step() {
  local name="$1"
  shift
  step_begin "$name"
  run_backend "$@"
  step_ok "$name"
}

ensure_rust_tools() {
  command -v cargo >/dev/null || die "未找到 cargo，请先安装 Rust toolchain。"
  if command -v rustup >/dev/null; then
    rustup component add rustfmt clippy >/dev/null 2>&1 || true
  fi
}

pg_ready() {
  command -v psql >/dev/null || return 1
  [[ -n "${DATABASE_URL:-}" ]] || return 1
  psql "$DATABASE_URL" -c 'SELECT 1' >/dev/null 2>&1
}

admin_url() {
  printf 'postgres://%s:%s@127.0.0.1:%s/postgres' \
    "$TEST_PG_USER" "$TEST_PG_PASSWORD" "$TEST_PG_PORT"
}

wait_for_pg() {
  local url="$1"
  local i
  for i in $(seq 1 40); do
    if psql "$url" -c 'SELECT 1' >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  return 1
}

start_test_postgres() {
  command -v docker >/dev/null || die "需要 Docker 才能自动启动测试库。"
  command -v psql >/dev/null || die "需要 psql 才能准备测试库。"
  step_begin "启动测试 PostgreSQL (:${TEST_PG_PORT})"
  # Compose 会自动加载仓库根目录 .env；这里显式覆盖，避免绑到业务库端口。
  POSTGRES_PASSWORD="$TEST_PG_PASSWORD" CHAINLOOM_PG_PORT="$TEST_PG_PORT" \
    docker compose -f "$TEST_COMPOSE" up -d --wait
  wait_for_pg "$(admin_url)" || die "测试库未能在端口 ${TEST_PG_PORT} 就绪。"
  step_ok "启动测试 PostgreSQL (:${TEST_PG_PORT})"
}

recreate_owned_db() {
  local admin
  admin="$(admin_url)"
  step_begin "重建空测试库 ${TEST_DB_NAME}"
  psql "$admin" -v ON_ERROR_STOP=1 -c \
    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname='${TEST_DB_NAME}' AND pid <> pg_backend_pid();" \
    >/dev/null
  psql "$admin" -v ON_ERROR_STOP=1 -c "DROP DATABASE IF EXISTS ${TEST_DB_NAME};" >/dev/null
  psql "$admin" -v ON_ERROR_STOP=1 -c "CREATE DATABASE ${TEST_DB_NAME};" >/dev/null
  export DATABASE_URL="postgres://${TEST_PG_USER}:${TEST_PG_PASSWORD}@127.0.0.1:${TEST_PG_PORT}/${TEST_DB_NAME}"
  OWNED_TEST_DB=1
  step_ok "重建空测试库 ${TEST_DB_NAME}"
}

# 推送前检查始终使用专用测试库，避免误伤业务库。
prepare_owned_test_db() {
  unset DATABASE_URL READ_DATABASE_URL INDEX_DATABASE_URL WORKER_DATABASE_URL \
    STATS_DATABASE_URL VERIFIER_DATABASE_URL || true
  start_test_postgres
  recreate_owned_db
}

# 场景测试：已设置 DATABASE_URL 则沿用；否则自动拉起专用测试库。
prepare_scenario_db() {
  if [[ -n "${DATABASE_URL:-}" ]]; then
    pg_ready || die "无法连接 DATABASE_URL=${DATABASE_URL}"
    return
  fi
  start_test_postgres
  recreate_owned_db
}

require_pg() {
  pg_ready || die "无法连接 DATABASE_URL=${DATABASE_URL:-<未设置>}"
}

assert_sync_db_empty() {
  local n
  n="$(psql "$DATABASE_URL" -XAtc 'SELECT count(*) FROM chain_state' 2>/dev/null || echo "err")"
  if [[ "$n" == "err" ]]; then
    die "无法查询 chain_state，请先 migrate 或检查 DATABASE_URL。"
  fi
  if [[ "$n" != "0" ]]; then
    die "sync.py 要求 chain_state 为空（当前 ${n} 行）。请换专用测试库，或不要设置 DATABASE_URL 让脚本自建空库。"
  fi
}

run_fmt() {
  ensure_rust_tools
  if [[ "$FIX_FMT" -eq 1 ]]; then
    step "cargo fmt --all" cargo fmt --all
  else
    step "cargo fmt --check" cargo fmt --all -- --check
  fi
}

run_clippy() {
  ensure_rust_tools
  step "cargo clippy (-D warnings)" \
    cargo clippy --locked --workspace --all-targets -- -D warnings
}

run_unit() {
  ensure_rust_tools
  step "cargo test --workspace" cargo test --locked --workspace
}

run_store() {
  ensure_rust_tools
  require_pg
  step "cargo test chainloom-store --ignored" \
    cargo test --locked -p chainloom-store -- --ignored
}

run_build() {
  ensure_rust_tools
  step "cargo build -p chainloom" cargo build --locked -p chainloom
}

run_migrate() {
  require_pg
  [[ -x "$BACKEND/target/debug/chainloom" ]] || run_build
  step "chainloom migrate" ./target/debug/chainloom migrate
}

run_freshness() {
  require_pg
  step_begin "psql tests/freshness.sql"
  psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f "$BACKEND/tests/freshness.sql"
  step_ok "psql tests/freshness.sql"
}

run_sync() {
  require_pg
  command -v python3 >/dev/null || die "需要 python3 才能跑 sync.py。"
  [[ -x "$BACKEND/target/debug/chainloom" ]] || run_build
  assert_sync_db_empty
  step_begin "python3 tests/sync.py"
  (cd "$BACKEND" && env -u READ_RPC_URL python3 tests/sync.py)
  step_ok "python3 tests/sync.py"
}

run_frontend() {
  command -v pnpm >/dev/null || die "需要 pnpm 才能跑前端检查。"
  [[ -d "$FRONTEND/node_modules" ]] || die "请先在 frontend/ 执行 pnpm install --frozen-lockfile。"
  step_begin "frontend lint:eslint + lint:tsc"
  (cd "$FRONTEND" && pnpm lint:eslint && pnpm lint:tsc)
  step_ok "frontend lint:eslint + lint:tsc"
}

run_local_evm() {
  require_pg
  command -v python3 >/dev/null || die "需要 python3 才能跑 local_evm.py。"
  command -v anvil >/dev/null || die "需要 Anvil 才能跑 local_evm.py。"
  [[ -n "${SOLC_PATH:-}" ]] || die "请设置 SOLC_PATH 后再跑 local-evm。"
  [[ -x "$BACKEND/target/debug/chainloom" ]] || run_build
  assert_sync_db_empty
  step_begin "python3 tests/local_evm.py"
  (cd "$BACKEND" && TEST_CHANNELS=true python3 tests/local_evm.py)
  step_ok "python3 tests/local_evm.py"
}

# 与 .github/workflows/backend.yml 对齐的完整后端门禁。
run_ci_suite() {
  run_fmt
  run_clippy
  run_unit
  prepare_owned_test_db
  run_store
  run_build
  run_migrate
  run_freshness
  run_sync
}
