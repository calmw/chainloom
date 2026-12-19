\set ON_ERROR_STOP on
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
DO $$
BEGIN
 IF EXISTS(
 WITH expected AS (
 SELECT coalesce((timestamp AT TIME ZONE 'UTC')::date,'-infinity') AS day,count(*) n,sum(coalesce(tx_count,0)) t,sum(coalesce(gas_used,0)) g
 FROM blocks WHERE canonical GROUP BY 1)
 SELECT FROM expected FULL JOIN canonical_days USING(day)
 WHERE coalesce(n,0)<>coalesce(blocks,0) OR coalesce(t,0)<>coalesce(transactions,0) OR coalesce(g,0)<>coalesce(gas_used,0)
 ) OR (SELECT sum(total) FROM explorer_counts WHERE kind='address') IS DISTINCT FROM (SELECT count(*) FROM addresses)
 OR (SELECT ROW(sum(total),sum(finished)) FROM explorer_counts WHERE kind='trace') IS DISTINCT FROM
 (SELECT ROW(count(*)::numeric,(count(*) FILTER(WHERE state='done'))::numeric) FROM jobs WHERE kind='trace' AND state<>'cancelled')
 THEN RAISE EXCEPTION 'rollup mismatch'; END IF;
END$$;
COMMIT;
