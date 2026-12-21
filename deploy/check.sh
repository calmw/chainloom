#!/usr/bin/env bash
# 多场景测试入口。推送前请用无参数的 ./deploy/pre-push.sh。
set -euo pipefail

# shellcheck source=deploy/check-lib.sh
source "$(cd "$(dirname "$0")" && pwd)/check-lib.sh"

NEED_FMT=0
NEED_CLIPPY=0
NEED_UNIT=0
NEED_STORE=0
NEED_BUILD=0
NEED_MIGRATE=0
NEED_FRESHNESS=0
NEED_SYNC=0
NEED_FRONTEND=0
NEED_LOCAL_EVM=0
KEEP_DB=0
SCENARIOS=()

usage() {
  cat <<'EOF'
用法: ./deploy/check.sh <场景> [场景...] [选项]

推送前请直接跑: ./deploy/pre-push.sh

场景（可组合，按依赖顺序执行）:
  fmt            cargo fmt --check
  clippy         cargo clippy，warnings 视为错误
  unit           cargo test --workspace（不需要数据库）
  store          chainloom-store 忽略测试（需要 PostgreSQL 17）
  build          编译 chainloom
  freshness      migrate 后跑 tests/freshness.sql
  sync           migrate 后跑 tests/sync.py（要求空库）
  integration    freshness + sync
  rust           fmt + clippy + unit + store + build
  ci             对齐 GitHub Actions backend.yml
  fast           fmt + clippy + build（跳过测试）
  frontend       前端 eslint + tsc
  local-evm      tests/local_evm.py（需 Anvil 与 SOLC_PATH）
  all            ci + frontend

选项:
  --fix-fmt      先执行 cargo fmt，再做其余检查
  --keep-db      自动拉起的测试库不重建（仅在未设置 DATABASE_URL 时有效）
  -q, --quiet    减少横幅输出
  -h, --help     显示本说明

兼容旧参数:
  --fast              等同场景 fast
  --no-unit           从默认/ci 中去掉 unit 与 store
  --no-integration    从默认/ci 中去掉 freshness 与 sync

数据库:
  未设置 DATABASE_URL 时，脚本会启动 deploy/test-postgres.yaml，
  并重建空库 chainloom_check（默认端口 55467，可用 CHAINLOOM_TEST_PG_PORT 改）。
  若自行提供 DATABASE_URL，请使用专用空库，勿指向业务库。

示例:
  ./deploy/check.sh unit
  ./deploy/check.sh fmt clippy unit
  ./deploy/check.sh integration
  ./deploy/check.sh ci
  DATABASE_URL=postgres://localhost/chainloom_ci ./deploy/check.sh sync
EOF
}

add_scenario() {
  local name="$1"
  case "$name" in
    fmt) NEED_FMT=1 ;;
    clippy) NEED_CLIPPY=1 ;;
    unit) NEED_UNIT=1 ;;
    store) NEED_STORE=1 ;;
    build) NEED_BUILD=1 ;;
    freshness)
      NEED_BUILD=1
      NEED_MIGRATE=1
      NEED_FRESHNESS=1
      ;;
    sync)
      NEED_BUILD=1
      NEED_MIGRATE=1
      NEED_SYNC=1
      ;;
    integration)
      add_scenario freshness
      add_scenario sync
      ;;
    rust)
      add_scenario fmt
      add_scenario clippy
      add_scenario unit
      add_scenario store
      add_scenario build
      ;;
    ci)
      add_scenario rust
      add_scenario freshness
      add_scenario sync
      ;;
    fast)
      add_scenario fmt
      add_scenario clippy
      add_scenario build
      ;;
    frontend) NEED_FRONTEND=1 ;;
    local-evm)
      NEED_BUILD=1
      NEED_MIGRATE=1
      NEED_LOCAL_EVM=1
      ;;
    all)
      add_scenario ci
      add_scenario frontend
      ;;
    *)
      echo "未知场景: $name" >&2
      usage >&2
      exit 2
      ;;
  esac
}

SKIP_UNIT=0
SKIP_INTEGRATION=0
LEGACY_DEFAULT=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --fast) add_scenario fast ;;
    --no-unit) SKIP_UNIT=1 ;;
    --no-integration) SKIP_INTEGRATION=1 ;;
    --fix-fmt) FIX_FMT=1 ;;
    --keep-db) KEEP_DB=1 ;;
    -q | --quiet) QUIET=1 ;;
    -h | --help)
      usage
      exit 0
      ;;
    --*)
      echo "未知参数: $1" >&2
      usage >&2
      exit 2
      ;;
    *)
      SCENARIOS+=("$1")
      add_scenario "$1"
      ;;
  esac
  shift
done

if [[ ${#SCENARIOS[@]} -eq 0 && "$NEED_FMT$NEED_CLIPPY$NEED_UNIT$NEED_STORE$NEED_BUILD$NEED_MIGRATE$NEED_FRESHNESS$NEED_SYNC$NEED_FRONTEND$NEED_LOCAL_EVM" == "0000000000" ]]; then
  # 无场景时保持旧默认：跑完整 CI 套件，便于 ./deploy/check.sh 继续可用。
  LEGACY_DEFAULT=1
  add_scenario ci
fi

if [[ "$SKIP_UNIT" -eq 1 ]]; then
  NEED_UNIT=0
  NEED_STORE=0
fi
if [[ "$SKIP_INTEGRATION" -eq 1 ]]; then
  NEED_MIGRATE=0
  NEED_FRESHNESS=0
  NEED_SYNC=0
fi

needs_db() {
  [[ "$NEED_STORE" -eq 1 || "$NEED_MIGRATE" -eq 1 || "$NEED_FRESHNESS" -eq 1 || "$NEED_SYNC" -eq 1 || "$NEED_LOCAL_EVM" -eq 1 ]]
}

main() {
  if [[ "$QUIET" -eq 0 ]]; then
    if [[ "$LEGACY_DEFAULT" -eq 1 ]]; then
      echo "未指定场景，按 ci 执行。推送前也可用 ./deploy/pre-push.sh"
    else
      echo "测试场景: ${SCENARIOS[*]:-legacy flags}"
    fi
  fi

  [[ "$NEED_FMT" -eq 1 ]] && run_fmt
  [[ "$NEED_CLIPPY" -eq 1 ]] && run_clippy
  [[ "$NEED_UNIT" -eq 1 ]] && run_unit

  if needs_db; then
    if [[ -n "${DATABASE_URL:-}" ]]; then
      prepare_scenario_db
    else
      start_test_postgres
      if [[ "$KEEP_DB" -eq 1 ]] && psql "$(admin_url)" -XAtc "SELECT 1 FROM pg_database WHERE datname='${TEST_DB_NAME}'" | grep -q 1; then
        export DATABASE_URL="postgres://${TEST_PG_USER}:${TEST_PG_PASSWORD}@127.0.0.1:${TEST_PG_PORT}/${TEST_DB_NAME}"
        OWNED_TEST_DB=1
      else
        recreate_owned_db
      fi
    fi
  fi

  [[ "$NEED_STORE" -eq 1 ]] && run_store

  # store 测试会 migrate；sync 仍要求 chain_state 为空。自建库时在集成前再清一次。
  if [[ "$OWNED_TEST_DB" -eq 1 && "$NEED_STORE" -eq 1 && ( "$NEED_SYNC" -eq 1 || "$NEED_LOCAL_EVM" -eq 1 ) && "$KEEP_DB" -eq 0 ]]; then
    recreate_owned_db
  fi

  [[ "$NEED_BUILD" -eq 1 ]] && run_build
  [[ "$NEED_MIGRATE" -eq 1 ]] && run_migrate
  [[ "$NEED_FRESHNESS" -eq 1 ]] && run_freshness
  [[ "$NEED_SYNC" -eq 1 ]] && run_sync
  [[ "$NEED_LOCAL_EVM" -eq 1 ]] && run_local_evm
  [[ "$NEED_FRONTEND" -eq 1 ]] && run_frontend

  if [[ "$QUIET" -eq 0 ]]; then
    echo ""
    echo -e "${GREEN}全部检查通过。${NC}"
  fi
}

main
