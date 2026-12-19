// Node 22+. Called only with the temporary local node created by local_evm.py.
import assert from 'node:assert/strict';
const [api, node, from, to] = process.argv.slice(2);
const ws = new WebSocket(api.replace('http:', 'ws:').replace('/api/v1/', '/socket/v2/websocket?vsn=2.0.0'));
const send = (...args) => ws.send(JSON.stringify(args));
const timer = setTimeout(() => { console.error('Phoenix channel timeout');process.exit(1); }, 18000);
let block=false, balance=false;
ws.onopen = () => send('1','1','blocks:new_block','phx_join',{});
ws.onmessage = async ({data}) => {
  const [join,ref,topic,event,payload] = JSON.parse(data);
  if (event === 'phx_reply') {
    assert.equal(payload.status, 'ok');
    if (ref === '1') {
      send('4','4','addresses:'+to,'phx_join',{});
      send(null,'2','phoenix','heartbeat',{});
    } else if (ref === '2') {
      await new Promise(resolve => setTimeout(resolve, 2500));
      const result = await fetch(node, {method:'POST', headers:{'content-type':'application/json'},
        body:JSON.stringify({jsonrpc:'2.0',id:1,method:'eth_sendTransaction',params:[{from,to,value:'0x1',gas:'0x5208'}]})});
      assert.ok('result' in await result.json());
    } else if (ref === '3') {
      clearTimeout(timer);
      console.log('PASS: Phoenix join, heartbeat, Anvil new block, address balance and leave');
      ws.close();
    }
  } else if (event === 'new_block') {
    assert.equal(topic,'blocks:new_block');
    assert.equal(join,'1');
    assert.equal(payload.block.height,3);
    block=true;
  } else if (event==='current_coin_balance') {
    assert.equal(topic,'addresses:'+to);
    assert.equal(payload.block_number,3);
    assert.ok(BigInt(payload.coin_balance)>0n);
    balance=true;
  }
  if (block && balance) {
    block=false;
    send('1','3','blocks:new_block','phx_leave',{});
  }
};
