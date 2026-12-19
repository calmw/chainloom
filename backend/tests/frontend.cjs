// Run from frontend/ with an indexed database containing a contract and a token.
const {chromium} = require(process.cwd() + '/node_modules/@playwright/test');
const assert = require('node:assert/strict');
const url = 'http://localhost:3000';
async function get(path) {
  const response=await fetch(url+'/node-api/proxy/api/v2/'+path);
  assert.ok(response.ok, path);
  return response.json();
}
(async()=>{
 const tx = (await get('transactions')).items[0].hash;
 const token = (await get('tokens')).items[0].address_hash;
 const browser=await chromium.launch({channel:'chrome',headless:true});
 try {
  const page=await browser.newPage();
  const failures=[],topics=new Set();
  page.on('pageerror',e=>failures.push(e.message));
  page.on('response',r=>{if(r.url().includes('/api/v2/')&&r.status()>=400) failures.push([r.url(),r.status()]);});
  page.on('websocket',s=>{
   if(!s.url().includes('/socket/v2/'))return;
   s.on('framereceived',f=>{
    const [, ,topic,event,reply]=JSON.parse(f.payload.toString());
    if(event==='phx_reply'&&reply.status==='ok')topics.add(topic);
   });
  });
  for (const path of ['/','/blocks','/txs','/block/2','/tx/'+tx,'/address/'+token,'/tokens','/token/'+token]) {
    await page.goto(url+path,{timeout:180000,waitUntil:'domcontentloaded'});
    await page.waitForTimeout(4000);
    const text=await page.locator('body').innerText();
    assert.doesNotMatch(text,/Something went wrong|Application error|Page not found/i,path);
    assert.ok(text.length>100,path);
    console.log(path);
  }
  assert.deepEqual(failures,[]);
  assert.ok(topics.has('blocks:new_block'));
  assert.ok(topics.has('transactions:new_transaction_feed'));
  console.log('PASS: Next.js routes and channels', [...topics]);
 } finally { await browser.close(); }
})().catch(e=>{console.error(e);process.exitCode=1;});
