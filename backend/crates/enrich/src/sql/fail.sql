UPDATE jobs
SET state=CASE WHEN attempts>=7 THEN 'dead' ELSE 'queued' END,attempts=attempts+1,
 retry_at=now()+interval '30 seconds',lease_token=NULL,lease_until=NULL,last_error=kind||' failed'
WHERE id=$1 AND lease_token::text=$2;
