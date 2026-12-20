UPDATE jobs
SET state='leased',lease_token=gen_random_uuid(),lease_until=now()+interval '60 seconds'
WHERE id IN (
 SELECT id FROM jobs
 WHERE state='queued' AND retry_at<=now()
 AND kind IN ('contract_code','native_balance','erc20_metadata','token_balance','trace','state_changes','nft_metadata','uncle','nft_uri')
 ORDER BY priority DESC, retry_at, id
 LIMIT $1
 FOR UPDATE SKIP LOCKED
)
RETURNING id,block_hash,object_key,lease_token::text,epoch,kind;
