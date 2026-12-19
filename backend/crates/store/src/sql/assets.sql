WITH events AS MATERIALIZED (
 SELECT tx,idx,batch,standard,decode(contract,'hex') c,decode(sender,'hex') s,
 decode(recipient,'hex') r,id,amount FROM jsonb_to_recordset($2)
 AS t(tx int,idx int,batch int,standard text,contract text,sender text,recipient text,id numeric,amount numeric)
), addr AS (
 INSERT INTO addresses(address)
 SELECT c FROM events UNION SELECT s FROM events UNION SELECT r FROM events ORDER BY 1
 ON CONFLICT DO NOTHING
), registry AS (
 INSERT INTO token_registry(contract) SELECT DISTINCT c FROM events ORDER BY c ON CONFLICT DO NOTHING
), nft AS (
 INSERT INTO instance_snapshots(contract,token_id,owner,source_block,tx_index,log_index,batch_index)
 SELECT c,id,NULLIF(r,decode(repeat('00',20),'hex')),$1,tx,idx,batch FROM events
 WHERE standard='ERC-721' ON CONFLICT DO NOTHING
), balances AS (
 INSERT INTO jobs(kind,block_hash,object_key,epoch)
 SELECT DISTINCT 'token_balance',$1,c||holder||CASE WHEN standard='ERC-1155' THEN convert_to(id::text,'UTF8') ELSE ''::bytea END,$3
 FROM events CROSS JOIN LATERAL (VALUES(s),(r)) h(holder)
 WHERE $4 AND holder<>decode(repeat('00',20),'hex')
 ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE SET
 state='queued',epoch=excluded.epoch,retry_at=now(),attempts=0,lease_token=NULL,lease_until=NULL WHERE jobs.state IN ('dead','cancelled')
)
INSERT INTO token_transfers(block_hash,tx_index,log_index,batch_index,contract,sender,recipient,token_id,amount,standard)
SELECT $1,tx,idx,batch,c,s,r,id,amount,standard FROM events ON CONFLICT DO NOTHING;
