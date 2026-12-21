#!/bin/sh
# 重新同步服务账号密码并执行 deploy/grants.sql（升级迁移或拉代码后若遇 permission denied / 密码失败可跑）。
set -eu
cd "$(dirname "$0")/.."
export COMPOSE_FILE="${COMPOSE_FILE:-compose.yaml:deploy/services.yaml}"

docker compose run --rm roles

SERVICES="api indexer worker stats verifier"
echo "重建后端容器以加载 .env 中的密码并重连数据库（仅 restart 不会更新环境变量）…"
docker compose up -d --force-recreate $SERVICES

if command -v curl >/dev/null; then
  sleep 2
  if curl -fsS "http://127.0.0.1:${CHAINLOOM_API_PORT:-8080}/health/ready" >/dev/null; then
    echo "health/ready OK"
  else
    echo "health/ready 未通过，请执行: docker compose logs --since 2m api" >&2
    exit 1
  fi
fi

echo "完成。查看最近日志: docker compose logs --since 1m api"