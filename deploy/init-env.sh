#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
set -C
{
  while IFS= read -r line; do
    case "$line" in
      *_PASSWORD=|VERIFIER_TOKEN=)
        secret=$(openssl rand -hex 32) || exit 1
        printf '%s%s\n' "$line" "$secret" ;;
      *) printf '%s\n' "$line" ;;
    esac
  done < .env.example
} > .env || exit 1
echo '请填写 .env 中的 RPC_URL、NETWORK_RPC_URL、CHAIN_ID、GENESIS_HASH 和 START_HEIGHT'
