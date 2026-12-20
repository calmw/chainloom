INSERT INTO jobs(kind,block_hash,object_key,epoch)
SELECT 'state_changes',$1,$1,$2 WHERE NOT EXISTS (
 SELECT FROM state_change_blocks WHERE block_hash=$1 AND exact_coin
)
ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE SET
 state='queued',epoch=excluded.epoch,attempts=0,retry_at=now()
WHERE jobs.state IN ('dead','done','cancelled')
