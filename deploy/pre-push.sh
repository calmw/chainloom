#!/usr/bin/env bash
# 推送前检查：无参数，对齐 GitHub Actions「Rust backend / test」。
set -euo pipefail

if [[ $# -gt 0 ]]; then
  echo "用法: ./deploy/pre-push.sh" >&2
  echo "本脚本不接受参数。按场景测试请用 ./deploy/check.sh --help" >&2
  exit 2
fi

# shellcheck source=deploy/check-lib.sh
source "$(cd "$(dirname "$0")" && pwd)/check-lib.sh"

echo "推送前检查：fmt、clippy、单元测试、store 约束、编译、freshness、sync.py"
echo "测试库由脚本自动拉起，无需设置 DATABASE_URL。"

run_ci_suite

echo ""
echo -e "${GREEN}推送前检查全部通过。${NC}"
