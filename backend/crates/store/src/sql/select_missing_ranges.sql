SELECT jsonb_build_object('chain_id',chain_id::text,'observed_height',observed_height,
 'live_height',live_height,'complete_through',complete_through,'epoch',epoch,'coverage_revision',coverage_revision,
 'missing_blocks',(SELECT coalesce(sum(hi-lo+1),0)
FROM missing_ranges),'updated_at',updated_at)
FROM chain_state;
