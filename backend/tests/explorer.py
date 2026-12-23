"""Exercise the REST and query adapters against the reorg fixture in sync.py."""
import json
from urllib.request import Request, urlopen


def check(address, tx, sql):
    api = "http://127.0.0.1:39191"
    def get(path):
        with urlopen(api + "/api/v2/" + path, timeout=10) as res:
            return json.load(res)

    erc721 = "0x" + "cd" * 20
    erc1155 = "0x" + "ef" * 20
    for group, suffixes in [
        ("", ["stats", "stats/charts/transactions", "main-page/indexing-status", "transactions/stats",
              "main-page/transactions", "main-page/blocks", "transactions", "transactions?filter=pending",
              "blocks", "blocks?type=reorg", "blocks?type=uncle", "addresses", "tokens", "token-transfers",
              "withdrawals", "withdrawals/counters", "internal-transactions", "smart-contracts", "smart-contracts/counters",
              "search?q=TOKEN", "search/quick?q="+address, "search/check-redirect?q="+tx]),
        ("blocks/15", ["", "/transactions", "/internal-transactions", "/withdrawals"]),
        ("transactions/"+tx, ["", "/logs", "/internal-transactions", "/token-transfers"]),
        ("addresses/"+address, ["", "/tabs-counters", "/counters", "/transactions", "/internal-transactions",
                                "/token-transfers", "/blocks-validated", "/logs", "/withdrawals", "/tokens",
                                "/token-balances","/coin-balance-history-by-day", "/nft", "/coin-balance-history"]),
        ("tokens/"+address, ["", "/transfers", "/counters", "/holders"]),
        ("tokens/"+erc721, ["/instances", "/instances/0", "/instances/0/transfers", "/instances/0/transfers-count", "/instances/0/holders"]),
        ("smart-contracts/"+address, [""]),
    ]:
        for suffix in suffixes:
            try:
                assert get(group+suffix) is not None
            except Exception as e:
                raise AssertionError(group+suffix) from e
    raw_trace = get("transactions/"+tx+"/raw-trace")
    assert any(item.get("action", {}).get("value") == "0x2" for item in raw_trace)
    assert get("transactions/"+tx+"/logs")["items"][0]["decoded"]["parameters"][2]["value"]=="0"
    assert float(get("stats/charts/market")["chart_data"][0]["closing_price"])==12.5
    sql("""INSERT INTO logs(block_hash,tx_index,log_index,emitter,topic0,topic1,topic2,topic3,data)
      SELECT block_hash,tx_index,9,emitter,
      decode('49628fd1471006c1482da88028e9ce4dbb080b815c9b0344d39e5a8e6ec1419f','hex'),
      decode(repeat('aa',32),'hex'),topic2,topic1,
      decode(repeat('00',32)||repeat('00',31)||'01'||repeat('00',31)||'07'||repeat('00',31)||'03','hex')
      FROM logs JOIN blocks ON hash=block_hash WHERE canonical AND blocks.height=15 AND log_index=0""")
    route="proxy/account-abstraction/operations"
    assert get(route)["items"]==[]
    sql("INSERT INTO entry_points SELECT DISTINCT emitter,'v0.7' FROM logs WHERE log_index=9")
    op=get(route+"?sender="+address+"&transaction_hash="+tx)["items"][0]
    assert op["fee"]=="7" and op["status"] and get(route+"/"+op["hash"])["gas_used"]=="3"
    assert get("blocks?type=uncle")["items"][0]["height"]==1
    assert get("withdrawals")["items"][0]["amount"]=="7000000000"
    assert get("transactions?filter=pending")["items"][0]["value"]=="3"
    assert get("tokens/"+erc721+"/instances/0")["metadata"]["name"]=="Chainloom"
    assert get("tokens/"+erc1155+"/instances/7")["token_uri"].endswith("%064x"%7)
    assert get("blocks?limit=2")["next_page_params"]["block_number"] == 14
    assert get("blocks?limit=2&block_number=14")["items"][0]["height"] == 13
    assert get("blocks/19/countdown")["remaining_blocks_count"]=="4"
    assert get("config/indexer")["indexer_enabled"]
    assert get("config/csv-export")["limit"]==10000
    assert get("config/backend")["chain_type"]=="default"
    expected_verify = [
        "flattened-code",
        "standard-input",
        "multi-part",
        "sourcify",
        "vyper-code",
        "vyper-multi-part",
        "vyper-standard-input",
        "stylus-github-repository",
        "proxy",
    ]
    cfg = get("smart-contracts/verification/config")
    assert set(expected_verify) <= set(cfg["verification_options"])
    assert cfg.get("is_rust_verifier_microservice_enabled") is True
    langs = get("config/smart-contracts/languages")
    assert set(langs["languages"]) >= {"solidity", "vyper", "stylus_rust"}
    assert get("stats/charts/secondary-coin-market")["chart_data"]==[]
    assert get("tokens/bridged")["items"]==[] and get("tokens/bridged")["supported"] is False
    assert get("beacon/deposits")["items"]==[] and get("beacon/deposits/count")["count"]==0
    holders=get("tokens/"+address+"/holders?limit=1")
    if holders["next_page_params"]:
        nxt=holders["next_page_params"]
        query="tokens/"+address+"/holders?limit=1&value=%s&address_hash=%s"%(nxt["value"],nxt["address_hash"])
        if nxt.get("token_id") not in (None, "null"):
            query += "&token_id="+str(nxt["token_id"])
        nxt_page=get(query)
        assert nxt_page["items"][0]["address"]["hash"] != holders["items"][0]["address"]["hash"] or nxt_page["items"][0].get("token_id") != holders["items"][0].get("token_id")
    missing="0x"+"ee"*20
    def filtered(query):
        return get("advanced-filters?"+query)["items"]
    for field in ("to_address_hashes_to_include","from_address_hashes_to_include","token_contract_address_hashes_to_include"):
        assert not filtered(field+"="+missing)
    assert filtered("to_address_hashes_to_include="+missing+","+address)
    assert not filtered("from_address_hashes_to_include="+address+"&to_address_hashes_to_include="+missing+"&address_relation=and")
    assert filtered("from_address_hashes_to_include="+address+"&to_address_hashes_to_include="+missing+"&address_relation=or")
    tokens=filtered("token_contract_address_hashes_to_include="+erc1155)
    assert tokens and all(t["token"]["address_hash"]==erc1155 for t in tokens)
    coins=filtered("token_contract_address_hashes_to_include=native")
    assert coins and all(t["record_type"]=="coin" for t in coins)
    assert not filtered("token_contract_address_hashes_to_include=native&from_address_hashes_to_exclude="+address)
    filters=get("advanced-filters?limit=1")
    if filters["next_page_params"]:
        nxt=filters["next_page_params"]
        nxt_page=get("advanced-filters?limit=1&block_number=%s&transaction_index=%s&index=%s&batch_log_index=%s&record_type=%s"%(nxt["block_number"],nxt["transaction_index"],nxt["index"],nxt["batch_log_index"],nxt["record_type"]))
        assert nxt_page["items"]==[] or nxt_page["items"][0] != filters["items"][0]
    methods = get("advanced-filters/methods")
    assert isinstance(methods, list) and methods and methods[0]["method_id"]
    assert isinstance(get("advanced-filters")["items"], list)
    assert isinstance(get("stats/hot-smart-contracts?scale=1d")["items"], list)
    assert get("addresses/"+address+"/nft/collections")["items"] is not None
    assert get("transactions/"+tx+"/state-changes")["items"] is not None
    assert get("transactions/"+tx+"/summary")["data"]["summaries"]
    assert get("tokens/"+erc721+"/instances/0/media-type")["animation_media_type"] is None
    page=get("token-transfers?limit=1")
    if page["next_page_params"]:
        nxt=page["next_page_params"]
        query="token-transfers?limit=1&block_number=%s&index=%s"%(nxt["block_number"],nxt["index"])
        if nxt.get("index_in_batch") is not None:
            query += "&batch_log_index=%s&index_in_batch=%s"%(nxt["batch_log_index"],nxt["index_in_batch"])
        nxt_page=get(query)
        assert not nxt_page["items"] or nxt_page["items"][0] != page["items"][0]
        official=get("token-transfers?limit=1&block_number=%s&index=%s"%(nxt["block_number"],nxt["index"]))
        assert official["items"]==[] or official["items"][0]["log_index"] != page["items"][0]["log_index"] or official["items"][0]["block_number"] != page["items"][0]["block_number"]
    assert get("stats")["total_blocks"]=="16" and get("stats")["total_transactions"]=="3"
    assert get("main-page/indexing-status")["finished_indexing"]
    assert get("transactions?limit=1")["next_page_params"]["block_number"]==15
    assert get("transactions?block_number=15&index=0")["items"][0]["block_number"]==3
    assert get("addresses/"+address+"/transactions?filter=from&block_number=15&index=0")["items"][0]["block_number"]==3
    assert len(get("transactions/"+tx+"/token-transfers?type=ERC-1155")["items"])==2
    assert len(get("tokens?type=ERC-721")["items"])==1
    assert len(get("internal-transactions?transaction_hash="+tx+"&include_zero_value=false")["items"])==1
    assert get("blocks?limit=2&block_number=14")["items"][0]["height"] == 13
    withdrawals=get("withdrawals?limit=1")
    if withdrawals["next_page_params"]:
        nxt=withdrawals["next_page_params"]
        nxt_page=get("withdrawals?limit=1&index=%s"%nxt["index"])
        assert not nxt_page["items"] or nxt_page["items"][0]["index"] != withdrawals["items"][0]["index"]
    assert get("transactions/"+tx)["block_number"] == 15
    assert get("tokens/"+erc1155+"/instances/7/holders")["items"][0]["value"] == "115"
    assert get("tokens/"+erc721+"/instances/0")["owner"]["hash"] == address
    assert get("search/quick?q=15")[0]["block_number"] == 15
    with urlopen(api+"/api/v2/addresses/"+address+"/transactions/csv") as res:
        assert res.headers.get_content_type() == "text/csv" and tx in res.read().decode()
    query = json.dumps({"query": "{block(number:15){number} transaction(hash:\""+tx+"\"){blockNumber}}"}).encode()
    with urlopen(Request(api+"/api/v1/graphql",query,{"Content-Type":"application/json"})) as res:
        assert json.load(res)["data"]["transaction"]["blockNumber"] == 15
    assert json.load(urlopen(api+"/api?module=account&action=balance&address="+address))["result"] == "115"
    assert get("config/public-metrics")["update_period_hours"]==24
    assert get("config/db-background-migrations")["migrations"]==[]
    with urlopen(Request(api+"/api/v2/key", b"{}", {"Content-Type":"application/json"})) as res:
        assert json.load(res)["message"]=="OK"
    assert get("optimism/batches")["items"]==[]
    assert get("proxy/account-abstraction/status")["enabled"]
    validators=get("validators/stability")["items"]
    assert len(validators)==1 and validators[0]["address"]["hash"]==address and validators[0]["blocks_validated_count"]==16
    req=Request(api+"/api/v2/tokens/batch", json.dumps({"address_hashes":[address]}).encode(), {"Content-Type":"application/json"})
    assert json.load(urlopen(req))[0]["address_hash"]==address
    with urlopen(api+"/api/v1/search?q="+address) as res:
        assert json.load(res)["items"]
    assert json.load(urlopen(api+"/api?module=account&action=txlistinternal&address="+address))["status"]=="1"
    assert json.load(urlopen(api+"/api?module=contract&action=getsourcecode&address="+address))["status"]=="1"
    print("PASS: explorer queries, pagination, CSV, GraphQL and account compatibility")


def accounts(sql,address):
    from urllib.error import HTTPError
    first=sql("SELECT cl_private.issue_account('test-a')")
    second=sql("SELECT cl_private.issue_account('test-b')")
    def request(key, path, method="GET", body=None):
        data=json.dumps(body).encode() if body else None
        headers={"Authorization":"Bearer "+key,"Content-Type":"application/json"}
        req=Request("http://127.0.0.1:39191/api/account/v2/user/"+path,data,headers,method=method)
        with urlopen(req,timeout=5) as res:
            return json.load(res)
    assert request(first,"info")["name"]=="test-a"
    for path in ["watchlist","tags/address"]:
        entry=request(first,path,"POST",dict(name="owner",address_hash=address))
        assert request(first,path)["items"][0]["address_hash"]==address
        assert not request(second,path)["items"]
        assert not request(second,path+"/"+str(entry["id"]),"DELETE")["deleted"]
    abi=request(first,"custom_abis","POST",dict(name="erc20",address_hash=address,abi=[{"type":"function","name":"transfer"}]))
    assert request(first,"custom_abis")["items"][0]["id"]==abi["id"]
    host="http://127.0.0.1:39191"
    otp=json.load(urlopen(Request(host+"/api/account/v2/send_otp", json.dumps({"email":"user@example.com"}).encode(), {"Content-Type":"application/json"})))
    token_res=urlopen(Request(host+"/api/account/v2/confirm_otp", json.dumps({"email":"user@example.com","code":otp["dev_code"]}).encode(), {"Content-Type":"application/json"}))
    assert json.load(token_res)["ok"]
    key=request(first,"api_keys","POST",dict(name="reader"))
    assert request(key["api_key"],"watchlist")["items"][0]["name"]=="owner"
    assert request(first,"api_keys","GET")[0]["api_key"]!=key["api_key"]
    assert request(first,"api_keys/"+str(key["id"]),"DELETE")["deleted"]
    try:
        request(key["api_key"],"watchlist")
        raise AssertionError("revoked key accepted")
    except HTTPError as e:
        assert e.code==401
    print("PASS: private watchlist, tag isolation and key revocation")
