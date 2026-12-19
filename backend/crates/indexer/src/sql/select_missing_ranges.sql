SELECT lo,hi,gen_random_uuid()::text
FROM missing_ranges
WHERE priority>0 AND NOT paused AND retry_at<=now() AND (lease_until IS NULL OR lease_until<=now())
ORDER BY CASE WHEN $1 THEN created_at END,priority,hi DESC
LIMIT 1
FOR UPDATE SKIP LOCKED;
