INSERT INTO missing_ranges(lo,hi,priority,epoch,attempts,lease_token,lease_until)
 SELECT i,i,$3,$4,$5,$6::text::uuid,now()+interval '3 minutes'
FROM generate_series($1::bigint,$2::bigint) i;
