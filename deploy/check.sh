#!/usr/bin/env bash
# 本地检查：默认对齐 .github/workflows/backend.yml 的 Rust test job。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BACKEND="$ROOT/backend"

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

FAST=0
SKIP_INTEGRATION=0
SKIP_UNIT=0
FIX_FMT=0
QUIET=0

usage() {
  cat <<'EOF'
用法: ./deploy/check.sh [选项]

检查项（默认全开；与 GitHub Actions「Rust backend / test」一致）:

  1. cargo fmt --check     Rust 代码格式（失败时可用 --fix-fmt）
  2. cargo clippy          静态分析，warnings 视为错误
  3. cargo test            workspace 单元/集成测试（需 PostgreSQL）
  4. cargo test --ignored  chainloom-store 约束测试（同上）
  5. cargo build           编译 chainloom 二进制（sync 依赖 target/debug/chainloom）
  6. chainloom migrate     将测试库 schema 升到最新迁移
  7. freshness.sql         余额/代币/合约「来源块」投影是否正确（事务内回滚）
  8. sync.py               端到端：模拟节点 + indexer/worker/api + review_fixes.sql

未包含（需另跑）: 前端 lint/Playwright、local_evm.py、shared_csv.py、
deploy/grants.sql 权限演练、Prometheus 规则校验。见 docs/26 与 backend/tests/README.md。

选项:
  --fast              仅 1–2 和 5（提交前最快，不需要数据库）
  --no-unit           跳过 3–4
  --no-integration    跳过 6–8（仍会 migrate 吗：否，与集成一并跳过）
  --fix-fmt           执行 cargo fmt 后再做其余检查
  -q, --quiet         减少横幅输出
  -h, --help          显示本说明

环境:
  DATABASE_URL        默认 postgres://postgres:test@127.0.0.1:5432/postgres
                      跑 3–8 时请用**专用空库**（sync 要求 chain_state 无行）；勿用业务库。

示例:
  ./deploy/check.sh --fast
  createdb chainloom_ci && DATABASE_URL=postgres://localhost/chainloom_ci ./deploy/check.sh
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --fast) FAST=1 ;;
    --no-unit) SKIP_UNIT=1 ;;
    --no-integration) SKIP_INTEGRATION=1 ;;
    --fix-fmt) FIX_FMT=1 ;;
    -q | --quiet) QUIET=1 ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      echo "未知参数: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
  shift
done

if [[ "$FAST" -eq 1 ]]; then
  SKIP_UNIT=1
  SKIP_INTEGRATION=1
fi

export DATABASE_URL="${DATABASE_URL:-postgres://postgres:test@127.0.0.1:5432/postgres}"

STEP_START=0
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
  if ! command -v cargo >/dev/null; then
    echo -e "${RED}未找到 cargo，请先安装 Rust toolchain。${NC}" >&2
    exit 1
  fi
  if command -v rustup >/dev/null; then
    rustup component add rustfmt clippy >/dev/null 2>&1 || true
  fi
}

pg_ready() {
  command -v psql >/dev/null || return 1
  psql "$DATABASE_URL" -c 'SELECT 1' >/dev/null 2>&1
}

require_pg() {
  if ! pg_ready; then
    echo -e "${RED}无法连接 DATABASE_URL=${DATABASE_URL}${NC}" >&2
    echo "提交前可只跑: ./deploy/check.sh --fast" >&2
    exit 1
  fi
}

assert_sync_db_empty() {
  local n
  n="$(psql "$DATABASE_URL" -XAtc 'SELECT count(*) FROM chain_state' 2>/dev/null || echo "err")"
  if [[ "$n" == "err" ]]; then
    echo -e "${RED}无法查询 chain_state，请先 migrate 或检查 DATABASE_URL。${NC}" >&2
    exit 1
  fi
  if [[ "$n" != "0" ]]; then
    echo -e "${RED}sync.py 要求 chain_state 为空（当前 ${n} 行）。请换专用测试库或 drop 后重建。${NC}" >&2
    exit 1
  fi
}

main() {
  ensure_rust_tools

  if [[ "$FIX_FMT" -eq 1 ]]; then
    step "cargo fmt --all" cargo fmt --all
  else
    step "cargo fmt --check" cargo fmt --all -- --check
  fi

  step "cargo clippy (-D warnings)" \
    cargo clippy --locked --workspace --all-targets -- -D warnings

  if [[ "$SKIP_UNIT" -eq 0 ]]; then
    require_pg
    step "cargo test --workspace" cargo test --locked --workspace
    step "cargo test chainloom-store --ignored" \
      cargo test --locked -p chainloom-store -- --ignored
  fi

  step "cargo build -p chainloom" cargo build --locked -p chainloom

  if [[ "$SKIP_INTEGRATION" -eq 0 ]]; then
    require_pg
    step "chainloom migrate" ./target/debug/chainloom migrate

    step_begin "psql tests/freshness.sql"
    psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f "$BACKEND/tests/freshness.sql"
    step_ok "psql tests/freshness.sql"

    assert_sync_db_empty
    step_begin "python3 tests/sync.py"
    (cd "$BACKEND" && python3 tests/sync.py)
    step_ok "python3 tests/sync.py"
  fi

  if [[ "$QUIET" -eq 0 ]]; then
    echo ""
    echo -e "${GREEN}全部检查通过。${NC}"
  fi
}

main "$@"