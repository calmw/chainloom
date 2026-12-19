WITH sync AS (
 SELECT greatest(coalesce(live_height-start_height+1,0),0) n,
 coalesce((SELECT sum(hi-lo+1) FROM missing_ranges),0) gaps,live_height FROM chain_state
), traces AS (
 SELECT count(*) n,count(*) FILTER(WHERE state='done') done FROM jobs
 WHERE kind='trace' AND state<>'cancelled'
)
SELECT jsonb_build_object('finished_indexing_blocks',s.gaps=0 AND live_height IS NOT NULL,
 'indexed_blocks_ratio',coalesce(greatest(0,1-s.gaps/nullif(s.n,0)),0),
 'finished_indexing',s.gaps=0 AND live_height IS NOT NULL AND t.n=t.done,
 'indexed_internal_transactions_ratio',coalesce(t.done::numeric/nullif(t.n,0),1)) FROM sync s CROSS JOIN traces t
