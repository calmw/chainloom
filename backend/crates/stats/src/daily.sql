WITH series AS (
 SELECT day,blocks,transactions,gas_used::text AS gas_used
 FROM canonical_days WHERE blocks>0 AND day BETWEEN (now() AT TIME ZONE 'UTC')::date-($1::integer-1) AND (now() AT TIME ZONE 'UTC')::date
)
SELECT jsonb_build_object('chain_id',chain_id::text,'epoch',epoch,'live_height',live_height,
 'coverage_revision',coverage_revision,'start_height',start_height,'complete_through',complete_through,
 'has_gaps',EXISTS(SELECT FROM missing_ranges),
 'items',coalesce((SELECT jsonb_agg(series ORDER BY day DESC) FROM series),'[]'::jsonb))
FROM chain_state;
