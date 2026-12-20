"""Read-only warm API benchmark. Uses the retained fixtures from doc 18."""
import os
import time
from concurrent.futures import ThreadPoolExecutor
from urllib.request import urlopen
from state_changes import hashes, relay

api = os.environ.get("TEST_API", "http://127.0.0.1:8080")
paths = {
    "proxy": f"addresses/{relay}",
    "compiler": "smart-contracts/verification/config",
    "state_changes": f"transactions/{hashes[8]}/state-changes",
}


def request(path):
    start = time.perf_counter()
    with urlopen(api + "/api/v2/" + path, timeout=20) as res:
        assert res.status == 200 and res.read()
    return (time.perf_counter() - start) * 1000


for name, path in paths.items():
    request(path)
    with ThreadPoolExecutor(4) as pool:
        times = sorted(pool.map(request, [path] * 100))
    print(f"{name} n=100 threads=4 P50={times[49]:.2f} P95={times[94]:.2f} ms")
