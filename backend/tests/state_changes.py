"""Read-only regression for the 22 transactions recorded in document 18."""
import json
import os
import re
from pathlib import Path
from urllib.parse import urlencode
from urllib.request import Request, urlopen

API = os.getenv("TEST_API", "http://127.0.0.1:39453") + "/api/v2/"
RPC = os.getenv("TEST_RPC", "http://127.0.0.1:8575")
doc = next((Path(__file__).resolve().parents[2] / "docs").glob("18-*.md")).read_text()
hashes = re.findall(r"localhost:3000/tx/(0x[a-f0-9]{64})", doc)
points, relay, nft, wide = re.findall(r"localhost:3000/address/(0x[a-f0-9]{40})", doc)


def get(path):
    with urlopen(API + path, timeout=10) as response:
        return json.load(response)


def rpc(method, *params):
    data = json.dumps(dict(id=1, jsonrpc="2.0", method=method, params=params)).encode()
    with urlopen(Request(RPC, data, {"Content-Type": "application/json"}), timeout=15) as response:
        return json.load(response)["result"]


def paged(path, limit, count, **filters):
    items, cursor = [], {}
    while len(items) < count:
        page = get(path + "?" + urlencode(dict(cursor, limit=limit, **filters)))
        items.extend(page["items"])
        cursor = page["next_page_params"]
        if not cursor:
            break
        assert page["items"] and len(page["items"]) == limit
    return items


def native(tx):
    diff = rpc("debug_traceTransaction", tx, dict(tracer="prestateTracer",
               tracerConfig=dict(diffMode=True, disableCode=True, disableStorage=True)))
    changes = {}
    for addr in diff["pre"].keys() | diff["post"].keys():
        before = int(diff["pre"].get(addr, {}).get("balance", "0x0"), 16)
        after = int(diff["post"][addr].get("balance", hex(before)), 16) if addr in diff["post"] else 0
        if before != after:
            changes[addr.lower()] = (before, after)
    return changes


def check():
    assert len(hashes) == 22 and int(rpc("eth_chainId"), 16) == 100000
    for i, tx in enumerate(hashes):
        path = "transactions/" + tx
        info = get(path)
        receipt = rpc("eth_getTransactionReceipt", tx)
        assert info["block_number"] == int(receipt["blockNumber"], 16)
        assert int(info["gas_used"]) == int(receipt["gasUsed"], 16)
        assert (info["status"] == "ok") == (receipt["status"] == "0x1")
        assert len(get(path + "/logs")["items"]) == len(receipt["logs"])
        if i == 5:
            assert info["revert_reason"]["parameters"][0]["value"] == "intentional test revert"
        path += "/state-changes"
        rows = get(path)["items"]
        assert rows == paged(path, 1, 10)
        coins, tokens = {}, {}
        for row in rows:
            addr = row["address"]["hash"].lower()
            before, after = int(row["balance_before"]), int(row["balance_after"])
            assert after - before == int(row["change"]) != 0
            if row["type"] == "coin":
                coins[addr] = (before, after)
            else:
                tokens[row["token"]["address_hash"].lower(), addr] = (before, after)
        assert len(rows) == len(coins) + len(tokens)
        assert coins == native(tx), (i + 1, coins)
        sender = receipt["from"].lower()
        if i in (5, 6, 16, 17, 18, 19):
            assert not tokens and set(coins) == {sender}
        if i == 7:
            assert tokens == {(nft, sender): (3, 2), (nft, relay): (0, 1)}
        if 8 <= i <= 15:
            assert tokens[points, relay] == ((52+i)*10**18, (53+i)*10**18)
        if i == 20:
            assert tokens[wide, sender] == (0, 2**200)
        if i == 21:
            assert tokens == {(wide, sender): (2**200, 2**200-2**160), (wide, relay): (0, 2**160)}
    token = get("tokens/" + nft)
    assert (token["name"], token["symbol"]) == ("Chainloom Local Collectible", "CLNFT")
    for asset in (points, nft, wide):
        holders = get("tokens/" + asset + "/holders")["items"]
        assert len(holders) == 2
        for item in holders:
            data = "0x70a08231" + item["address"]["hash"][2:].zfill(64)
            assert int(item["value"]) == int(rpc("eth_call", dict(to=asset, data=data), "latest"), 16)
    window = dict(age_from="2026-12-20T04:05:17Z", age_to="2026-12-20T04:07:27Z")
    feed = get("advanced-filters?limit=30&" + urlencode(window))["items"]
    assert any(item["transaction_hash"] == hashes[21] for item in feed)
    assert feed == paged("advanced-filters", 3, len(feed), **window)[:len(feed)]
    assert hashes[19] not in {item["transaction_hash"] for item in feed}
    print("PASS 22 receipts, native diffs, token balances, NFT metadata, pagination", len(feed))


if __name__ == "__main__":
    check()
