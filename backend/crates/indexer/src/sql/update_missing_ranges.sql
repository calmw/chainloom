UPDATE missing_ranges
SET attempts=attempts+1,priority=3,lease_token=NULL,lease_until=NULL,
 retry_at=now()+make_interval(secs=>least(300,power(2,least(attempts,9)))),last_error='block import failed'
WHERE lo=$1 AND lease_token::text=$2 AND lease_until>now();
