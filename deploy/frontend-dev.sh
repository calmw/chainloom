#!/usr/bin/env bash
set -eo pipefail
cd "$(dirname "$0")/../frontend"
export PATH="$PWD/node_modules/.bin:$PATH"
source tools/dev-server/run_steps.sh
env_args=(-e ../deploy/frontend.env)
env_from_file() {
  local key=$1
  [[ -f ../.env ]] || return 0
  awk -F= -v key="$key" '$1==key {print substr($0, index($0, "=")+1); exit}' ../.env
}
if [[ -n "${CHAIN_ID:-}" ]]; then
  env_args+=(-v "NEXT_PUBLIC_NETWORK_ID=$CHAIN_ID")
elif chain_id=$(env_from_file CHAIN_ID) && [[ -n "$chain_id" ]]; then
  env_args+=(-v "NEXT_PUBLIC_NETWORK_ID=$chain_id")
fi
if rpc_url=$(env_from_file NETWORK_RPC_URL) && [[ -n "$rpc_url" ]]; then
  env_args+=(-v "NEXT_PUBLIC_NETWORK_RPC_URL=$rpc_url")
fi
if api_host=$(env_from_file API_HOST) && [[ -n "$api_host" ]]; then
  env_args+=(-v "NEXT_PUBLIC_API_HOST=$api_host")
fi
if api_port=$(env_from_file API_PORT) && [[ -n "$api_port" ]]; then
  env_args+=(-v "NEXT_PUBLIC_API_PORT=$api_port")
fi
if stats_host=$(env_from_file STATS_API_HOST) && [[ -n "$stats_host" ]]; then
  env_args+=(-v "NEXT_PUBLIC_STATS_API_HOST=$stats_host")
fi
if wallet_id=$(env_from_file WALLET_CONNECT_PROJECT_ID) && [[ -n "$wallet_id" ]]; then
  env_args+=(-v "NEXT_PUBLIC_WALLET_CONNECT_PROJECT_ID=$wallet_id")
fi
prepare_assets
run_with_envs 'source ./deploy/scripts/export_pro_api_flag.sh && ./deploy/scripts/make_envs_script.sh && next dev --hostname 127.0.0.1 -p $NEXT_PUBLIC_APP_PORT'
