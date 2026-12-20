#!/bin/sh
# Run from repository root against the local doc 18 fixtures.
set -eu
export COMPOSE_FILE=${COMPOSE_FILE:-compose.yaml:deploy/services.yaml}
export API_MEMORY_LIMIT=256m API_HEAVY_QUERY_CONCURRENCY=4 CACHE_TOTAL_MAX_MB=1
export CACHE_MEMORY_SAMPLE_MS=100 CACHE_MEMORY_HIGH_WATERMARK=75 CACHE_MEMORY_LOW_WATERMARK=55
export STATE_CHANGES_CACHE_MAX_MB=128 PROXY_CACHE_MAX_MB=32 COMPILER_CACHE_MAX_MB=1
export STATE_CHANGES_CACHE_ENABLED=true STATE_CHANGES_CACHE_TTL_SECONDS=300
export TEST_API=http://127.0.0.1:39489
id=
stop_test() {
    if [ -n "$id" ]; then docker stop -t 3 "$id" >/dev/null; id=; fi
}
trap stop_test EXIT
start_test() {
    id=$(docker compose run --rm -d -e API_RATE_LIMIT_DISABLED=true --no-deps -p 127.0.0.1:39489:8080 api)
    curl --retry 15 --retry-connrefused --retry-delay 1 -fs "$TEST_API/metrics" >/dev/null
    sleep 1
}
check() {
    python3 -B backend/tests/cache_pressure.py "$1"
}
export CACHE_MAX_ENTRY_KB=512 API_MEMORY_BUDGET_MB=0
start_test
check fill
status=$(docker inspect -f '{{.State.OOMKilled}} {{.RestartCount}} {{.HostConfig.Memory}}' "$id")
echo "$status"
test "$status" = "false 0 268435456"
docker exec "$id" cat /sys/fs/cgroup/memory.peak
stop_test
export CACHE_MAX_ENTRY_KB=1
start_test
check oversize
stop_test
export CACHE_MAX_ENTRY_KB=512 API_MEMORY_BUDGET_MB=64
start_test
docker exec "$id" sh -c 'head -c 52428800 /dev/zero >/dev/shm/guard-ballast'
sleep 1
check pressure
docker exec "$id" sh -c ': >/dev/shm/guard-ballast'
sleep 1
check resume
