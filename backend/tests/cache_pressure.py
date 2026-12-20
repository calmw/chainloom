"""Read-only API checks for isolated containers configured as in document 24."""
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import os
import sys
import time
from urllib.error import HTTPError
from urllib.request import urlopen

from state_changes import hashes

base = os.environ["TEST_API"].rstrip("/")


def fetch(path):
    with urlopen(base + path, timeout=20) as response:
        return response.read()


def metrics():
    return {line.split()[0]: float(line.split()[1])
            for line in fetch("/metrics").decode().splitlines()
            if line.startswith("chainloom_")}


def value(data, name, *labels):
    return sum(v for k, v in data.items() if k.split("{")[0] == "chainloom_" + name
               and all(label in k for label in labels))


def page(tx, size):
    return f"/api/v2/transactions/{tx}/state-changes?limit={size}"


def request(path):
    try:
        assert fetch(path)
        return 200
    except HTTPError as exc:
        if exc.code != 429 or exc.headers.get("Retry-After") != "1":
            raise
        return 429


def run():
    state = 'cache="state_changes"'
    before = metrics()
    assert value(before, "memory_sample_available") == 1
    assert len(hashes) == 22
    mode = sys.argv[1]
    if mode in ("oversize", "pressure", "resume"):
        assert value(before, "cache_admission_paused") == int(mode == "pressure")
        path = page(hashes[0], 49)
        assert fetch(path) == fetch(path)
        after = metrics()
        if mode == "resume":
            assert value(after, "cache_requests_total", state, 'result="hit"') > value(
                before, "cache_requests_total", state, 'result="hit"')
        else:
            assert value(after, "cache_skipped_total", state, f'reason="{mode}"') >= 2
            assert value(after, "cache_entries", state) == 0
        print(mode, "OK", value(after, "memory_usage_ratio"))
        return

    assert mode == "fill" and value(before, "heavy_limit") == 4
    assert 0 < value(before, "cache_capacity_bytes") <= 1048576
    paths = [page(tx, size) for size in range(10, 30) for tx in hashes]
    with ThreadPoolExecutor(4) as pool:
        assert Counter(pool.map(request, paths)) == {200: len(paths)}
    time.sleep(.5)
    full = metrics()
    weight = value(full, "cache_weight_bytes", state)
    capacity = value(full, "cache_capacity_bytes", state)
    evicted = value(full, "cache_removals_total", state, 'reason="size"')
    print("fill", len(paths), weight, capacity, evicted, flush=True)
    assert 0 < weight <= capacity and evicted > 0
    samples = [full]
    repeats = int(os.getenv("PRESSURE_REPEATS", "3"))
    with ThreadPoolExecutor(int(os.getenv("PRESSURE_CLIENTS", "64"))) as pool:
        jobs = [pool.submit(request, path) for path in paths * repeats]
        while any(not job.done() for job in jobs):
            samples.append(metrics())
            time.sleep(.05)
        codes = Counter(job.result() for job in jobs)
    time.sleep(.5)
    end = metrics()
    samples.append(end)
    print("burst", codes, "peak sampled RSS", max(
        value(m, "process_resident_memory_bytes") for m in samples),
        "final RSS", value(end, "process_resident_memory_bytes"))
    assert max(value(m, "memory_sample_bytes") for m in samples) < 256 * 1024 ** 2
    assert codes[200] and codes[429] == value(end, "heavy_rejected_total") > 0
    assert max(value(m, "heavy_active") for m in samples) <= 4
    assert value(end, "heavy_active") == 0
    assert value(end, "cache_weight_bytes", state) <= capacity


if __name__ == "__main__":
    run()
