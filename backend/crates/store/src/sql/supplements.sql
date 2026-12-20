WITH targets AS (
 SELECT 'uncle' kind,int4send((n-1)::int)||decode(substr(h,3),'hex') AS key
 FROM blocks b CROSS JOIN LATERAL jsonb_array_elements_text(b.extra->'uncles') WITH ORDINALITY u(h,n)
 WHERE b.hash=$1 AND $3 AND h ~ '^0x[a-fA-F0-9]{64}$'
 UNION
 SELECT 'nft_metadata',contract::bytea||CASE WHEN standard='ERC-721' THEN decode('01','hex') ELSE decode('02','hex') END
 FROM token_transfers WHERE block_hash=$1 AND $4 AND standard IN ('ERC-721','ERC-1155')
 UNION
 SELECT 'nft_uri',contract::bytea||CASE WHEN standard='ERC-1155' THEN decode('01','hex') ELSE decode('00','hex') END||convert_to(token_id::text,'UTF8')
 FROM token_transfers WHERE block_hash=$1 AND $4 AND token_id IS NOT NULL
)
INSERT INTO jobs(kind,block_hash,object_key,epoch) SELECT kind,$1,key,$2 FROM targets
ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE SET
 state='queued',epoch=excluded.epoch,retry_at=now(),attempts=0,lease_token=NULL,lease_until=NULL
 WHERE jobs.state IN ('dead','cancelled')
