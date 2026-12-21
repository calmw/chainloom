#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077

fill_secret_line() {
  line=$1
  case "$line" in
    *_PASSWORD=|VERIFIER_TOKEN=)
      secret=$(openssl rand -hex 32) || exit 1
      printf '%s%s\n' "$line" "$secret" ;;
    *) printf '%s\n' "$line" ;;
  esac
}

if [ -f .env ]; then
  added=0
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      ''|'#'*) continue ;;
      *=*)
        key=${line%%=*}
        if ! grep -q "^${key}=" .env; then
          fill_secret_line "$line" >> .env
          added=$((added + 1))
        fi
        ;;
    esac
  done < .env.example
  if [ "$added" -gt 0 ]; then
    echo "已有 .env：已从 .env.example 补齐 ${added} 个新变量（未改动已有项与密码）。"
  else
    echo "已有 .env：模板中的变量键均已存在，未作修改。"
  fi
  echo '请确认 .env 中的 RPC、链身份（CHAIN_ID / GENESIS_HASH / START_HEIGHT）与本地节点一致'
  exit 0
fi

set -C
{
  while IFS= read -r line || [ -n "$line" ]; do
    fill_secret_line "$line"
  done < .env.example
} > .env || exit 1
echo '已从 .env.example 生成 .env；若节点或链 ID 与模板不同，请改 RPC_URL 与链身份相关变量'