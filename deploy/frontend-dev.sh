#!/usr/bin/env bash
set -eo pipefail
cd "$(dirname "$0")/../frontend"
export PATH="$PWD/node_modules/.bin:$PATH"
source tools/dev-server/run_steps.sh
env_args=(-e ../deploy/frontend.env)
if [[ -n "$CHAIN_ID" ]]; then
  env_args+=(-v "NEXT_PUBLIC_NETWORK_ID=$CHAIN_ID")
fi
prepare_assets
run_with_envs 'source ./deploy/scripts/export_pro_api_flag.sh && ./deploy/scripts/make_envs_script.sh && next dev --hostname 127.0.0.1 -p $NEXT_PUBLIC_APP_PORT'
