"""Run against an empty migrated PostgreSQL 17 test DB. No public RPC calls."""
import json
import os
import subprocess as sp
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.request import urlopen

head = 12
fork = False
blocked = True
requests = []
runtime = "0x6000"
topic = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef"
source = "pragma solidity ^0.8.0; contract Sample { function val() external pure returns(uint){return 7;} }"
address = "0x" + "ab"*20
zero = "0x" + "00"*32
tx_hash = "0x" + "44"*32


def block_hash(n):
    return "0x%064x" % (n + 1 + (100 if fork and n >= 13 else 0))


def reply(req):
    method = req["method"]
    params = req.get("params", [])
    if method == "eth_chainId":
        return "0x1"
    if method=="eth_getBlockByNumber" and params[0]=="pending":
        return dict(transactions=[dict(hash="0x"+"77"*32, nonce="0x2", gas="0x123",value="0x3",to=address,input="0x", **{"from":address})])
    if method=="eth_getUncleByBlockHashAndIndex":
        return dict(hash="0x"+"55"*32,number="0x1",parentHash=block_hash(0),miner=address,timestamp="0x123",
                    gasLimit="0x200",gasUsed="0x80",difficulty="0x1")
    if method == "debug_traceBlockByHash":
        assert params[1]["tracer"] == "callTracer"
        n=(int(params[0],16)-1)%100
        h="0x%064x"%(500+n) if n in (2,3) else tx_hash
        return [dict(txHash=h,result=dict(type="CALL",calls=[dict(type="CALL",value="0x2",gasUsed="0xa",input="0x",to=address)]))]
    if method == "eth_getCode":
        return runtime
    if method in ("eth_getBalance", "eth_call"):
        height = int(params[1]["blockHash"],16) - 1
        if method == "eth_getBalance":
            return hex(height)
        selector = params[0]["data"]
        if selector.startswith(("0xc87b56dd", "0x0e89341c")):
            value = b"ipfs://document/{id}" if selector.startswith("0x0e") else b"data:application/json;base64,eyJuYW1lIjoiQ2hhaW5sb29tIn0="
            return "0x%064x%064x"%(32,len(value))+value.hex().ljust(128,"0")
        if selector in ("0x06fdde03","0x95d89b41"):
            return "0x" + ("TOKEN" + str(height)).encode().ljust(32, b"\0").hex()
        return "0x%064x" % (18 if selector=="0x313ce567" else height)
    if method == "eth_getTransactionReceipt":
        return reply({"method": "eth_getBlockReceipts", "params": [hex(int(params[0],16)-500)]})[0]
    n = head if params[0] == "latest" else int(params[0], 16)
    h = block_hash(n)
    pos = dict(blockNumber=hex(n), blockHash=h, transactionIndex="0x0")
    has_tx = n == (15 if fork else 13) or n in (2,3)
    x = ("0x%064x" % (n+500)) if n in (2,3) else tx_hash
    if method == "eth_getBlockReceipts":
        log = dict(**pos, transactionHash=x, address=address, logIndex="0x0", topics=[topic,zero,"0x"+"00"*12+"ab"*20], data=zero)
        nft = dict(log, address="0x"+"cd"*20, logIndex="0x1", topics=log["topics"]+[zero],data="0x")
        batch = dict(log, address="0x"+"ef"*20,logIndex="0x2",
            topics=["0x4a39dc06d4c0dbc64b70af90fd698a233a518aa5d07e595d983b8c0526c8f7fb",zero,zero,log["topics"][2]],
            data="0x"+"".join("%064x"%v for v in [64,160,2,0,7,2,9,10]))
        return [dict(**pos, transactionHash=x, gasUsed="0x1", cumulativeGasUsed="0x1",
                     contractAddress=address, status="0x1", logsBloom="0x"+"00"*256,
                     logs=[log,nft,batch])] if has_tx else []
    assert method == "eth_getBlockByNumber"
    if params[1]:
        requests.append(n)
        if n == 1 and blocked:
            return None
    tx = dict(**pos, hash=x, nonce="0x0", value="0x1", gas="0x10000", input="0x60806040", to=None)
    tx["from"] = address
    return dict(number=hex(n), hash=h, parentHash=block_hash(n-1), miner=address,
                gasLimit="0x10000", gasUsed="0x1" if has_tx else "0x0",
                timestamp=hex(int(time.time())-100+n), size="0x10", stateRoot=zero, transactionsRoot=zero,
                receiptsRoot=zero, extraData="0x",uncles=["0x"+"55"*32] if n==2 else [],
                withdrawals=[dict(index="0x1",validatorIndex="0x5",address=address,amount="0x7")] if n==3 else [],
                transactions=[tx] if has_tx else [])


def response(req):
    row = {"id": req["id"], "jsonrpc": "2.0"}
    if req["method"] == "eth_getBlockReceipts" and req["params"][0] in ("0x2","0x3"):
        row["error"] = {"code": -32601, "message": "method not found"}
    else:
        row["result"] = reply(req)
    return row


class Node(BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps(dict(price=12.5,market_cap=100,timestamp=int(time.time()))).encode()
        if self.path.startswith("/ipfs/document/"):
            body = b'{"name":"downloaded","image":"ipfs://picture"}'
        elif self.path == "/ipfs/picture":
            body = b"\xff\xd8\xfffixture"
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if isinstance(req,list) and req[0]["params"][0] == "0x%064x" % 503:
            self.send_error(400)
            return
        data = [response(i) for i in reversed(req)] if isinstance(req, list) else response(req)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(data).encode())

    def log_message(self, *_):
        pass


def sql(stmt):
    return sp.check_output(["psql", os.environ["DATABASE_URL"], "-XAtc", stmt], text=True).strip()


def wait(stmt, expected):
    for _ in range(120):
        value = sql(stmt)
        if value == expected:
            return
        assert all(p.poll() is None for p in procs), "service exited"
        time.sleep(.2)
    raise AssertionError((stmt, value, expected))


def launch(mode):
    config = dict(env)
    if mode == "api":
        for key in ["DATABASE_URL", "RPC_URL", "CHAIN_ID", "GENESIS_HASH"]:
            config.pop(key)
    else:
        config["DATABASE_URL"] = os.environ.get("INDEX_DATABASE_URL" if mode == "indexer" else "WORKER_DATABASE_URL", env["DATABASE_URL"])
    p = sp.Popen(["target/debug/chainloom", "run", "--mode", mode], env=config)
    procs.append(p)
    return p


if __name__ == "__main__":
    assert sql("SELECT count(*) FROM chain_state") == "0", "use a fresh migrated database"
    if os.getenv("SOLC_PATH"):
        payload = {"language":"Solidity","sources":{"Sample.sol":{"content":source}},
                   "settings":{"optimizer":{"enabled":False,"runs":200},
                               "outputSelection":{"*":{"*":["evm.deployedBytecode.object"]}}}}
        compiled = sp.check_output([os.environ["SOLC_PATH"],"--standard-json","--no-import-callback"],
                                   input=json.dumps(payload),text=True)
        runtime = "0x"+json.loads(compiled)["contracts"]["Sample.sol"]["Sample"]["evm"]["deployedBytecode"]["object"]
    # Match the 16 concurrent Worker requests plus Indexer traffic.
    ThreadingHTTPServer.request_queue_size = 64
    node = ThreadingHTTPServer(("127.0.0.1", 0), Node)
    threading.Thread(target=node.serve_forever, daemon=True).start()
    env = dict(os.environ, RPC_URL=f"http://127.0.0.1:{node.server_port}", CHAIN_ID="1",
               GENESIS_HASH=block_hash(0), START_HEIGHT="0", INDEX_PENDING="true",INDEX_NFT_URI="true",INDEX_UNCLES="true",INDEX_TOKEN_BALANCES="true",INDEX_STATE_DIFFS="false",INDEX_TRACES="true",INDEX_NATIVE_BALANCES="true", INDEX_ERC20_METADATA="true", CHAINLOOM_BIND="127.0.0.1:39191",
               READ_DATABASE_URL=os.getenv("READ_DATABASE_URL", os.environ["DATABASE_URL"]),
               ACCOUNT_DEV_OTP="true")
    env.pop("READ_RPC_URL", None)
    env.update(IPFS_GATEWAY=env["RPC_URL"], MARKET_URL=env["RPC_URL"]+"/quote")
    procs = []
    try:
        launch("api")
        idx = launch("indexer")
        launch("worker")
        wait("SELECT count(*) FROM blocks WHERE canonical", "12")
        assert requests[0] == 12
        assert sql("SELECT DISTINCT roles FROM address_txs") == "5"
        # A second writer must fail without stealing the live session.
        other = launch("indexer")
        assert other.wait(10) != 0
        procs.remove(other)
        head = 13
        wait("SELECT live_height FROM chain_state", "13")
        idx.terminate()
        assert idx.wait(20) == 0
        procs.remove(idx)
        assert json.load(urlopen("http://127.0.0.1:39191/index-status"))["missing_blocks"] == 1
        # Simulate a lost retry record; the startup audit must reconstruct it.
        sql("DELETE FROM missing_ranges WHERE lo=1 AND hi=1")
        head = 15
        blocked = False
        requests.clear()
        launch("indexer")
        wait("SELECT complete_through FROM chain_state", "15")
        assert requests[0] == 15
        fork = True
        wait("SELECT complete_through FROM chain_state WHERE epoch=1", "15")
        wait("SELECT count(*) FROM jobs WHERE state NOT IN ('cancelled','done')", "0")
        assert int(sql("SELECT count(*) FROM jobs WHERE state='done'")) >= 34
        for table, count in [("token_transfers","12"),("internal_transactions","3")]:
            assert sql(f"SELECT count(*) FROM {table} JOIN blocks ON hash=block_hash WHERE canonical") == count
        assert sql("SELECT DISTINCT value FROM current_balances WHERE contract IS NOT NULL") == "115"
        assert sql("SELECT source_height FROM tokens WHERE standard='ERC-20'") == "15"
        assert sql("SELECT DISTINCT height FROM current_balances") == "15"
        assert sql("SELECT count(*) FROM blocks WHERE NOT canonical") == "3"
        assert sql("SELECT count(*) FROM canonical_transactions") == "3"
        assert sql("SELECT count(*) FROM logs JOIN blocks ON hash=block_hash WHERE canonical") == "9"
        assert sql("SELECT count(*) FROM missing_ranges") == "0"
        sql("DELETE FROM withdrawals")
        sql("DELETE FROM call_traces WHERE block_hash IN (SELECT hash FROM blocks WHERE height=2)")
        replay_env=dict(env,DATABASE_URL=env.get("INDEX_DATABASE_URL",env["DATABASE_URL"]))
        sql("DELETE FROM token_transfers WHERE block_hash IN (SELECT hash FROM blocks WHERE height=2)")
        sp.run(["target/debug/chainloom","replay","--from","2","--to","3"],env=replay_env,check=True)
        assert sql("SELECT count(*) FROM token_transfers JOIN blocks ON hash=block_hash WHERE canonical")=="12"
        wait("SELECT count(*) FROM jobs WHERE state NOT IN ('cancelled','done')", "0")
        assert int(sql("SELECT count(*) FROM jobs WHERE state='done'")) >= 34
        assert sql("SELECT count(*) FROM call_traces JOIN blocks ON hash=block_hash WHERE canonical")=="3"
        api="http://127.0.0.1:39191/api/v1/"
        assert sql("SELECT source_height FROM token_instances WHERE token_id=0")=="15"
        assert json.load(urlopen(api+"tokens/"+address))["metadata"]["height"]==15
        assert json.load(urlopen(api+"tokens/0x"+"cd"*20+"/instances/0"))["owner"]==address
        result=json.load(urlopen(api+"transactions/"+tx_hash+"/activity"))
        assert result["trace_status"]=="done" and result["calls"][0]["value"]=="2"
        assert len(result["transfers"])==4 and result["transfers"][-1]["amount"]=="10"
        assert result["logs"][0]["decoded"]["source"]=="builtin"
        assert result["logs"][1]["decoded"]["candidates"][0]["arguments"][2]["indexed"]
        assert result["logs"][2]["decoded"]["candidates"][0]["arguments"][-1]["value"]==["9","10"]
        assert len(json.load(urlopen(api+"addresses/"+address+"/balances"))["items"])==5
        assert json.load(urlopen(api+"signatures/0xa9059cbb"))["candidates"]==["transfer(address,uint256)"]
        wait("SELECT count(*) FROM native_market_history WHERE source='worker'", "1")
        path = sql("SELECT item->>'image_url' FROM explorer_instances WHERE item->'metadata'->>'name'='downloaded' LIMIT 1")
        assert path.startswith('/api/v2/') and urlopen("http://127.0.0.1:39191"+path).read()==b"\xff\xd8\xfffixture",path
        from explorer import check, accounts
        check(address, tx_hash, sql)
        accounts(sql,address)
        assert sql("SELECT count(*) FROM state_changes") == "0"
        assert sql("SELECT count(*) FROM jobs WHERE kind='state_changes'") == "0"
        sp.run(
            ["psql", os.environ["DATABASE_URL"], "-X", "-v", "ON_ERROR_STOP=1", "-f", "tests/review_fixes.sql"],
            check=True,
        )
        print("PASS: gap recovery, restart, reorg, tx re-inclusion, worker, independent API")
    finally:
        for child in procs:
            if child.poll() is None:
                child.terminate()
            child.wait(20)
        node.shutdown()
