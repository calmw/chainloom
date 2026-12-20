"""Two API processes on an isolated copy of the chain in doc 18, with owner and API DSNs."""
import json
import os
import subprocess
import time
from contextlib import contextmanager
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from uuid import UUID

if os.getenv("DISPOSABLE_CSV_FIXTURE") != "yes":
    raise SystemExit("Use a disposable PostgreSQL fixture")
A, B = ("http://127.0.0.1:" + str(n) for n in (39489, 39490))
path = "/api/v2/addresses/0xf613edfe7bc69989e8aa5838e7bfdbb8c36ccfd1/transactions/csv"


def sql(query):
    res = subprocess.run(["psql", os.environ["DATABASE_URL"], "-XAtq", "-v", "ON_ERROR_STOP=1"],
                         input=query, stdout=subprocess.PIPE, text=True)
    assert res.returncode == 0
    return res.stdout.strip()


def get(url, accept="application/json", status=200):
    try:
        with urlopen(Request(url, headers={"Accept": accept}), timeout=8) as response:
            assert response.status == status
            return response.read()
    except HTTPError as exc:
        if exc.code != status:
            raise
        return b""


@contextmanager
def api(root):
    proc = subprocess.Popen(["target/debug/chainloom", "run", "--mode", "api", "--bind",
                             root.split("//")[1]])
    try:
        for _ in range(100):
            assert proc.poll() is None
            try:
                get(root + "/health/live")
                break
            except OSError:
                time.sleep(.1)
        else:
            raise TimeoutError(root)
        yield
    finally:
        proc.terminate()
        proc.wait(timeout=10)


with api(A), api(B):
    raw = get(A + path, "text/csv")
    assert b"0x" in raw
    key = str(UUID(json.loads(get(A + path, status=202))["request_id"]))
    status_url = "/api/v2/csv-exports/" + key
    download = "/downloadFile?id=" + key
    meta = json.loads(get(B + status_url))
    assert meta["file_id"] == key and meta["status"] == "completed" and meta["expires_at"]
    assert get(B + download) == raw
    get(B + "/downloadFile?id=bad", status=404)
    get(B + "/api/v2/csv-exports/not-a-uuid", status=404)
with api(B):
    assert get(B + download) == raw
    sql(f"UPDATE csv_exports SET expires_at=now()-interval '1 second' WHERE id='{key}'")
    get(B + download, status=404)
    get(B + status_url, status=404)
    sql("SELECT * FROM csv_usage()")
    assert sql(f"SELECT count(*) FROM csv_exports WHERE id='{key}'") == "0"
    assert sql("""BEGIN;
        INSERT INTO csv_exports(body) SELECT 'x' FROM generate_series(1,4096);
        SELECT csv_store('over quota') IS NULL; ROLLBACK""") == "t"
print("PASS CSV byte equality, cross-instance status/download, restart, expiry, cleanup and quota")
