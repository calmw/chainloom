INSERT INTO jobs(kind,block_hash,object_key,epoch)
VALUES('contract_code',$1,$2,$3)
ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE
SET state='queued',epoch=excluded.epoch,retry_at=now(),attempts=0;
