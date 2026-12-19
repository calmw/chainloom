UPDATE jobs
SET state='leased',lease_token=gen_random_uuid(),lease_until=now()+interval '60 seconds'
WHERE id=(SELECT id
FROM jobs
WHERE kind IN ('contract_code','native_balance','erc20_metadata','token_balance','trace','uncle','nft_uri') AND ((state='queued' AND retry_at<=now()) OR (state='leased' AND lease_until<=now()))
ORDER BY (kind='contract_code') DESC,retry_at,id
LIMIT 1
FOR UPDATE SKIP LOCKED)
RETURNING id,block_hash,object_key,lease_token::text,epoch,kind;
