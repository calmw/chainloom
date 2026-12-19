-- Reconstruct only untracked holes. This scans intervals, not every chain height.
WITH tracked AS (
    SELECT int8range(lo,hi,'[]') AS span FROM coverage
    UNION ALL SELECT int8range(lo,hi,'[]') FROM missing_ranges
), holes AS (
    SELECT epoch, unnest(
        int8multirange(int8range(start_height,observed_height,'[]'))
        - coalesce((SELECT range_agg(span) FROM tracked), '{}'::int8multirange)
    ) AS span
    FROM chain_state WHERE observed_height IS NOT NULL
)
INSERT INTO missing_ranges(lo,hi,priority,epoch)
SELECT lower(span), upper(span)-1, 2, epoch FROM holes;
