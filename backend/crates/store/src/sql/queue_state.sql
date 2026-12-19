-- Only sample touched top-level addresses. Token calls require an ERC-20 shaped Transfer.
WITH targets AS (
 SELECT DISTINCT 'native_balance' AS kind, address::bytea AS key
 FROM address_txs WHERE block_hash=$1 AND $3
 UNION SELECT 'native_balance',address::bytea FROM withdrawals WHERE block_hash=$1 AND $3
 UNION
 SELECT 'erc20_metadata',emitter::bytea FROM logs
 WHERE block_hash=$1 AND $4 AND topic0=decode('ddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef','hex')
 AND topic1 IS NOT NULL AND topic2 IS NOT NULL AND topic3 IS NULL AND octet_length(data)=32
)
INSERT INTO jobs(kind,block_hash,object_key,epoch)
SELECT kind,$1,key,$2 FROM targets
ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE
SET state='queued',epoch=excluded.epoch,attempts=0,retry_at=now(),lease_token=NULL,lease_until=NULL WHERE jobs.state IN ('dead','cancelled');
