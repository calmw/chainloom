#!/bin/sh
# 从 .env 的 ENTRY_POINTS 写入 PostgreSQL entry_points。格式：0xAddr:v0.7,0xAddr2:v0.6
# 用法（仓库根目录）：set -a && . ./.env && set +a && ./deploy/seed-entry-points.sh
set -eu
: "${ENTRY_POINTS:=}"
: "${POSTGRES_PASSWORD:?Set POSTGRES_PASSWORD}"
: "${CHAINLOOM_PG_PORT:=55432}"
if [ -z "$ENTRY_POINTS" ]; then
  echo "ENTRY_POINTS empty, nothing to do"
  exit 0
fi
echo "$ENTRY_POINTS" | tr ',' '\n' | while IFS= read -r pair; do
  [ -z "$pair" ] && continue
  addr="${pair%%:*}"
  ver="${pair#*:}"
  [ "$addr" = "$pair" ] && ver="v0.7"
  addr=$(echo "$addr" | tr 'A-F' 'a-f')
  psql "postgresql://chainloom:${POSTGRES_PASSWORD}@127.0.0.1:${CHAINLOOM_PG_PORT}/chainloom" -v ON_ERROR_STOP=1 \
    -c "INSERT INTO entry_points(address, version) VALUES (decode('${addr#0x}','hex'), '$ver') ON CONFLICT (address) DO UPDATE SET version = EXCLUDED.version;"
done
echo "entry_points seeded"