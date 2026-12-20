"""Read-only latency sample using the transactions in document 18."""
import time
from concurrent.futures import ThreadPoolExecutor
from state_changes import get, hashes


def request(index):
    start = time.perf_counter()
    response = get(f"transactions/{hashes[index]}/state-changes")
    assert response["items"]
    return (time.perf_counter() - start) * 1000


if __name__ == "__main__":
    for i in range(len(hashes)):
        request(i)
    for workers in (1, 4):
        with ThreadPoolExecutor(workers) as pool:
            times = sorted(pool.map(request, list(range(len(hashes))) * 5))
        print(f"{workers} workers n={len(times)} P50={times[54]:.2f} P95={times[104]:.2f} ms")
