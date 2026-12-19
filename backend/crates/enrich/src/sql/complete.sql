UPDATE jobs
SET state='done',lease_token=NULL,lease_until=NULL,last_error=NULL
WHERE id=$1 AND lease_token::text=$2 AND lease_until>now() AND EXISTS(SELECT
FROM blocks
WHERE hash=$3 AND canonical);
