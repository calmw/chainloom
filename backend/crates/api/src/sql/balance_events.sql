-- Best effort. A delayed backfill can have a higher identity than a newer chain snapshot.
WITH batch AS MATERIALIZED (
 SELECT * FROM balance_snapshots WHERE id>$1 ORDER BY id DESC LIMIT 64
)
SELECT s.id, 'addresses:0x'||encode(s.address,'hex'),s.height,s.contract IS NULL,s.value::text,
 (SELECT closing_price::text FROM native_market_history WHERE day BETWEEN current_date-1 AND current_date ORDER BY day DESC LIMIT 1),
 b.canonical AND NOT EXISTS(
 SELECT FROM balance_snapshots n JOIN blocks nb ON nb.hash=n.block_hash AND nb.canonical
 WHERE n.address=s.address AND n.height>s.height
 AND n.contract IS NOT DISTINCT FROM s.contract AND n.token_id IS NOT DISTINCT FROM s.token_id)
FROM batch s JOIN blocks b ON b.hash=s.block_hash ORDER BY s.id
