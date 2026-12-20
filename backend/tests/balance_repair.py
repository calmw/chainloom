"""Destructive fixture. Run only against a disposable copy of the chain in doc 18."""
import json
import os
import subprocess
from urllib.request import urlopen
from state_changes import hashes, points, relay

if os.getenv("DISPOSABLE_BALANCE_FIXTURE") != "yes":
    raise SystemExit("Requires a disposable test database and two test API processes")


def sql(statement):
    return subprocess.check_output(
        ["psql", os.environ["DATABASE_URL"], "-XAtq", "-v", "ON_ERROR_STOP=1", "-c", statement],
        text=True).strip()


def check(expected):
    for port in (39489, 39490):
        url = f"http://127.0.0.1:{port}/api/v2/transactions/{hashes[8]}/state-changes"
        with urlopen(url, timeout=10) as response:
            data = json.load(response)
        assert "missing" not in data
        row = next(r for r in data["items"] if r["address"]["hash"].lower() == relay and r["type"] == "token")
        pair = row["balance_before"], row["balance_after"]
        want = (None, None) if expected is None else tuple(str(n*10**18) for n in (expected, expected+1))
        assert pair == want, (port, pair, want)


def replace_snapshot(condition, delta):
    sql(f"""WITH old AS (DELETE FROM balance_snapshots WHERE {condition} RETURNING *)
            INSERT INTO balance_snapshots(address,contract,height,block_hash,value)
            SELECT address,contract,height,block_hash,value+{delta} FROM old""")


asset = f"cl_hex(contract)='{points}' AND cl_hex(address)='{relay}'"
current = f"height=13287 AND {asset}"
parent = f"height=13286 AND {asset}"
job = f"""kind='token_balance' AND block_hash=(SELECT hash FROM blocks WHERE canonical AND height=13287)
          AND object_key=decode('{points[2:]+relay[2:]}','hex')"""
assert sql(f"SELECT count(*) FROM balance_snapshots WHERE {parent}") == '0'
check(60)
replace_snapshot(current, "1e18")
check(61)
sql(f"""INSERT INTO balance_snapshots(address,contract,height,block_hash,value)
        SELECT address,contract,13286,b.parent_hash,60e18 FROM balance_snapshots s
        JOIN blocks b ON b.hash=s.block_hash WHERE s.height=13287 AND {asset};
        DELETE FROM balance_snapshots WHERE {current}""")
check(60)
replace_snapshot(parent, "2e18")
check(62)
assert sql(f"SELECT state FROM jobs WHERE {job}") == 'done'
sql(f"DELETE FROM balance_snapshots WHERE {parent}")
check(None)
check(None)
assert sql(f"SELECT count(*) FROM jobs WHERE {job} AND state='queued'") == '1'
print("PASS two-instance refresh, parent fallback, deduplicated repair queue")

# Test with historical exact markers removed, so the sender really uses snapshots.
sender = "0xf613edfe7bc69989e8aa5838e7bfdbb8c36ccfd1"
native = f"contract IS NULL AND cl_hex(address)='{sender}'"


def native_row():
    with urlopen(f"http://127.0.0.1:39489/api/v2/transactions/{hashes[8]}/state-changes", timeout=10) as response:
        return next(r for r in json.load(response)["items"] if r["type"] == "coin"
                    and r["address"]["hash"].lower() == sender)


initial = native_row()
assert initial["balance_after"] is not None
sql(f"DELETE FROM balance_snapshots WHERE height=13287 AND {native}")
assert native_row() == initial
sql(f"DELETE FROM balance_snapshots WHERE height=13286 AND {native}")
assert native_row()["balance_after"] is None
assert sql(f"""SELECT count(*) FROM jobs WHERE kind='native_balance' AND state='queued'
            AND block_hash=(SELECT hash FROM blocks WHERE canonical AND height=13287)
            AND object_key=decode('{sender[2:]}','hex')""") == "1"
print("PASS native parent fallback and repair queue")
