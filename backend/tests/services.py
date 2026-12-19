"""Run after sync.py on a dedicated test database, with SOLC_PATH set for both scripts."""
import json
import os
import time
import subprocess as sp
from urllib.request import urlopen, Request
from urllib.error import HTTPError
from sync import source, sql, address


def call(port,path,body=None,expected=200):
    headers={"Authorization":"Bearer "+os.environ["VERIFIER_TOKEN"],"Content-Type":"application/json"}
    data=None if body is None else json.dumps(body).encode()
    req=Request(f"http://127.0.0.1:{port}"+path,data,headers)
    try:
        with urlopen(req,timeout=20) as r:
            assert r.status==expected
            return json.load(r)
    except HTTPError as err:
        if err.code!=expected:
            raise


children=[]
try:
    for mode,port in [("stats",39192),("verifier",39193)]:
        env=dict(os.environ)
        env["READ_DATABASE_URL"]=os.getenv("STATS_DATABASE_URL",os.environ["DATABASE_URL"])
        env["DATABASE_URL"]=os.getenv("VERIFIER_DATABASE_URL",os.environ["DATABASE_URL"])
        proc=sp.Popen(["target/debug/chainloom","run","--mode",mode,"--bind",f"127.0.0.1:{port}"],env=env)
        children.append(proc)
        for _ in range(100):
            assert proc.poll() is None
            try:
                urlopen(f"http://127.0.0.1:{port}/health/live").close()
                break
            except OSError:
                time.sleep(.1)
    report=call(39192,"/api/v1/stats/daily")
    assert report["epoch"]==1 and not report["has_gaps"]
    assert sum(day["transactions"] for day in report["items"])==3
    assert json.load(urlopen("http://127.0.0.1:39192/api/v1/counters"))["counters"]
    assert json.load(urlopen("http://127.0.0.1:39192/api/v1/lines"))["sections"]
    assert json.load(urlopen("http://127.0.0.1:39192/api/v1/lines/newTxns?resolution=DAY"))["chart"] is not None
    assert json.load(urlopen("http://127.0.0.1:39192/api/v1/pages/main"))["total_blocks"]["value"]
    assert json.load(urlopen("http://127.0.0.1:39192/api/v1/pages/transactions"))["transactions_24h"]
    assert json.load(urlopen("http://127.0.0.1:39192/api/v1/pages/contracts"))["total_contracts"]
    payload=dict(address=address,file="Sample.sol",contract="Sample",sources={"Sample.sol":source})
    call(39193,"/api/v1/verify",dict(payload,sources={"Sample.sol":source.replace("7;","8;")}),422)
    assert call(39193,"/api/v1/verify",payload)["match"]=="exact_runtime"
    assert not call(39193,"/api/v1/verify",payload)["inserted"]
    assert call(39193,"/api/v1/contracts/"+address)["height"]==15
    print("PASS: canonical stats, Solidity match, mismatch and replay")
finally:
    for proc in children:
        proc.terminate()
        proc.wait(20)
