UPDATE jobs
SET state='queued', lease_token=NULL, lease_until=NULL
WHERE state='leased' AND lease_until<=now();
