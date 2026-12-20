"""Isolated Anvil smoke test. Requires a fresh migrated test database and SOLC_PATH."""
import json
import os
import socket
import subprocess as sp
import time
from urllib.request import Request, urlopen
from sync import sql

source = """pragma solidity ^0.8.0;
contract Sample {
    event Transfer(address indexed from, address indexed to, uint256 amount);
    mapping(address => uint256) public balanceOf;
    uint256 public constant totalSupply = 100;
    uint8 public constant decimals = 18;
    string public constant name = "Local";
    string public constant symbol = "LOC";
    constructor() { balanceOf[msg.sender] = 100; }
    function move(address to, uint256 amount) external {
        balanceOf[msg.sender] -= amount;
        balanceOf[to] += amount;
        emit Transfer(msg.sender, to, amount);
        this.check(to);
    }
    function check(address to) external view { require(balanceOf[to] > 0); }
}"""


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def call(url, data=None):
    req = Request(url, None if data is None else json.dumps(data).encode(),
                  {"Content-Type": "application/json", "Authorization": "Bearer " + token})
    with urlopen(req, timeout=20) as res:
        return json.load(res)


def rpc(method, *params):
    res = call(node, dict(jsonrpc="2.0", id=1, method=method, params=params))
    assert "result" in res, res
    return res["result"]


def send(**fields):
    tx = rpc("eth_sendTransaction", {"from": account, "gas": "0x300000", **fields})
    for _ in range(50):
        receipt = rpc("eth_getTransactionReceipt", tx)
        if receipt:
            assert receipt["status"] == "0x1"
            return receipt
        time.sleep(.1)
    raise TimeoutError(tx)


def wait(query, value):
    for _ in range(100):
        assert all(p.poll() is None for p in children)
        if sql(query) == value:
            return
        time.sleep(.2)
    raise AssertionError(sql("SELECT kind,state,last_error FROM jobs"))


assert sql("SELECT count(*) FROM chain_state") == "0"
token = os.urandom(24).hex()
listen = port()
node = f"http://127.0.0.1:{listen}"
children = [sp.Popen(["anvil", "--host", "127.0.0.1", "--port", str(listen), "--silent"],
                     stdout=sp.DEVNULL)]
try:
    for _ in range(50):
        time.sleep(.1)
        assert children[0].poll() is None
        try:
            account, recipient = rpc("eth_accounts")[:2]
            break
        except OSError:
            continue
    else:
        raise TimeoutError("anvil")
    files = {"Sample.sol": {"content": source}}
    settings = {"outputSelection": {"*": {"*": ["evm.bytecode.object", "evm.methodIdentifiers"]}}}
    inp = dict(language="Solidity", sources=files, settings=settings)
    out = sp.check_output([os.environ["SOLC_PATH"], "--standard-json"], input=json.dumps(inp).encode())
    artifact = json.loads(out)["contracts"]["Sample.sol"]["Sample"]
    evm = artifact["evm"]
    address = send(data="0x" + evm["bytecode"]["object"])["contractAddress"]
    selector = evm["methodIdentifiers"]["move(address,uint256)"]
    data = "0x" + selector + recipient[2:].zfill(64) + ("%064x" % 7)
    tx = send(to=address, data=data)["transactionHash"]
    env = dict(os.environ, READ_RPC_URL=node, RPC_URL=node, GENESIS_HASH=rpc("eth_getBlockByNumber", "0x0", False)["hash"],
               CHAIN_ID=str(int(rpc("eth_chainId"), 16)), START_HEIGHT="0", VERIFIER_TOKEN=token,
               INDEX_NATIVE_BALANCES="true", INDEX_TOKEN_BALANCES="true", INDEX_TRACES="true", INDEX_ERC20_METADATA="true")
    urls = {}
    verifier_host = f"127.0.0.1:{port()}"
    env["VERIFIER_URL"] = f"http://{verifier_host}"
    for mode in ["api", "indexer", "worker", "verifier"]:
        bind = verifier_host if mode == "verifier" else f"127.0.0.1:{port()}"
        urls[mode] = "http://" + bind + "/api/v1/"
        config = env.copy()
        config["DATABASE_URL"] = env.get(mode.upper()+"_DATABASE_URL", env["DATABASE_URL"])
        if mode == "indexer":
            config["DATABASE_URL"] = env.get("INDEX_DATABASE_URL", env["DATABASE_URL"])
        config.setdefault("READ_DATABASE_URL", env["DATABASE_URL"])
        children.append(sp.Popen(["target/debug/chainloom", "run", "--mode", mode, "--bind", bind], env=config))
    wait("SELECT complete_through FROM chain_state", "2")
    wait("SELECT count(*) FROM jobs WHERE state <> 'done'", "0")
    assert sql("SELECT symbol FROM tokens") == "LOC"
    check = dict(address=address, file="Sample.sol", contract="Sample", sources={"Sample.sol": source})
    assert call(urls["verifier"]+"verify", check)["match"] == "exact_runtime"
    runtime = rpc("eth_getCode", address)
    record = dict(
        address=address,
        language="solidity",
        compiler="solc-exact",
        sources={"Sample.sol": source},
        abi=artifact["abi"],
        settings={"file": "Sample.sol", "contract": "Sample"},
        deployed_bytecode=runtime,
        provider="record-match-smoke",
    )
    assert call(urls["verifier"] + "record-match", record)["match"] == "exact_runtime"
    v2_api = urls["api"].replace("/api/v1/", "/api/v2/")
    solc_tag = sp.check_output([os.environ["SOLC_PATH"], "--version"], text=True).splitlines()[-1].strip()
    started = call(
        v2_api + f"smart-contracts/{address}/verification/via/flattened-code",
        dict(
            source_code=source,
            contract_name="Sample",
            compiler_version=solc_tag,
            is_optimization_enabled=False,
        ),
    )
    assert started.get("message") == "Smart-contract verification started"
    with urlopen(v2_api + "smart-contracts/verification/config", timeout=20) as res:
        verify_cfg = json.load(res)
    assert "sourcify" in verify_cfg["verification_options"]
    assert "proxy" in verify_cfg["verification_options"]
    read = call(urls["api"]+"contracts/"+address+"/read",dict(data="0x70a08231"+recipient[2:].zfill(64)))
    assert read["result"]==["7"]
    row = call(urls["api"]+"transactions/"+tx+"/activity")
    v2 = call(v2_api + "transactions/" + tx)
    assert v2["decoded_input"]["source"]=="verified" and v2["method"]=="move"
    assert row["decoded"]["source"] == "verified"
    assert row["decoded"]["candidates"][0]["signature"] == "move(address,uint256)"
    assert row["calls"][0]["decoded"]["candidates"][0]["signature"] == "check(address)"
    assert row["logs"][0]["decoded"]["source"] == "verified"
    assert row["transfers"][0]["amount"] == "7"
    items = call(urls["api"]+"addresses/"+recipient+"/balances")["items"]
    assert any(i["contract"] == address and i["value"] == "7" for i in items)
    changes = call(urls["api"].replace("/v1/", "/v2/")+"transactions/"+tx+"/state-changes")
    balances = {item["address"]["hash"].lower(): (item["balance_before"], item["balance_after"])
                for item in changes["items"] if item["type"] == "token"}
    assert balances == {account.lower(): ("100", "93"), recipient.lower(): ("0", "7")}, changes
    if os.getenv("TEST_CHANNELS")=="true":
        other=f"127.0.0.1:{port()}"
        children.append(sp.Popen(["target/debug/chainloom","run","--mode","api","--bind",other],env=env))
        for _ in range(100):
            try:
                call("http://"+other+"/api/v2/transactions/"+tx)
                break
            except OSError:
                time.sleep(0.1)
        else:
            raise TimeoutError("second API did not become ready")
        sp.run(["node","tests/channels.mjs",urls["api"],node,account,recipient,"http://"+other+"/api/v1/"],check=True,timeout=25)
    print("PASS: Anvil deployment, balanceOf, internal call and verified ABI")
finally:
    for proc in reversed(children):
        proc.terminate()
        proc.wait(15)
