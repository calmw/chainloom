#!/usr/bin/env bash
# Build Next.js on the host (more RAM than Docker build often has), then pack the runtime image.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT/frontend"

export NODE_OPTIONS="${NODE_OPTIONS:---max-old-space-size=8192}"
export NODE_ENV=production
export PATH="$PWD/node_modules/.bin:$PATH"
PNPM=(npx --yes pnpm@12.4.2)

if [[ ! -d node_modules ]]; then
  "${PNPM[@]}" install --frozen-lockfile
fi

set -a
# Same public env surface as the Docker builder stage (values are placeholders for compile-time inlining).
[[ -f "$ROOT/deploy/frontend.env" ]] && source "$ROOT/deploy/frontend.env"
[[ -f "$ROOT/.env" ]] && source "$ROOT/.env"
set +a

./deploy/scripts/build_sprite.sh
./deploy/scripts/collect_envs.sh ./docs/ENVS.md

"${PNPM[@]}" routes:generate
# Skip pnpm lint:tsc on the host (often stricter / incomplete workspace); Docker builder does full build when PREBUILT_NEXT=0.
"${PNPM[@]}" exec next build

cd "$ROOT"
export COMPOSE_FILE="${COMPOSE_FILE:-compose.yaml:deploy/services.yaml:deploy/frontend.yaml}"
export PREBUILT_NEXT=1
docker compose build frontend
echo "Done. Recreate: docker compose up -d --no-build --force-recreate frontend"