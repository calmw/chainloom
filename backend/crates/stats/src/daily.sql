WITH series AS (
 SELECT (timestamp AT TIME ZONE 'UTC')::date AS day, count(*) AS blocks,
        sum(tx_count) AS transactions, sum(gas_used)::text AS gas_used
 FROM blocks
 WHERE canonical AND timestamp >= (((now() AT TIME ZONE 'UTC')::date - ($1::integer-1)) AT TIME ZONE 'UTC')
 GROUP BY 1
)
SELECT jsonb_build_object('chain_id',chain_id::text,'epoch',epoch,'live_height',live_height,
 'coverage_revision',coverage_revision,'start_height',start_height,'complete_through',complete_through,
 'has_gaps',EXISTS(SELECT FROM missing_ranges),
 'items',coalesce((SELECT jsonb_agg(series ORDER BY day DESC) FROM series),'[]'::jsonb))
FROM chain_state;
