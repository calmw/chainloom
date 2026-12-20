-- Select page keys first. No RPC and no query per transfer. Never borrow a later fork's snapshot.
WITH target AS MATERIALIZED (
 SELECT c.block_hash,c.tx_index,p.exact_coin
 FROM canonical_transactions c LEFT JOIN state_change_blocks p USING(block_hash)
 WHERE c.tx_hash=$1
), page AS MATERIALIZED (
 SELECT s.* FROM target t JOIN state_changes s USING(block_hash,tx_index)
 ORDER BY (contract IS NOT NULL),address,contract,token_id LIMIT $2 OFFSET $3
), amounts AS (
 SELECT p.*,coalesce(p.exact_after,
  CASE WHEN p.contract IS NOT NULL OR (NOT p.is_miner AND EXISTS(
     SELECT FROM call_traces ct WHERE ct.block_hash=p.block_hash AND ct.tx_index=p.tx_index)
     AND NOT EXISTS(SELECT FROM withdrawals w WHERE w.block_hash=p.block_hash AND w.address=p.address))
   THEN b.value-p.later_delta END) ending
 FROM page p LEFT JOIN balance_snapshots b ON b.block_hash=p.block_hash AND b.address=p.address
  AND b.contract IS NOT DISTINCT FROM p.contract AND b.token_id IS NOT DISTINCT FROM p.token_id
), checked AS (
 SELECT *,ending>=0 AND ending-delta>=0 AND greatest(ending,ending-delta)<
  115792089237316195423570985008687907853269984665640564039457584007913129639936 AS valid
 FROM amounts
)
SELECT jsonb_build_object('ready',exact_coin IS NOT NULL,'items',coalesce((
 SELECT jsonb_agg(jsonb_build_object('address',cl_address(a.address),'is_miner',a.is_miner,
  'balance_before',CASE WHEN valid THEN (ending-delta)::text END,
  'balance_after',CASE WHEN valid THEN ending::text END,'change',delta::text,
  'type',CASE WHEN a.contract IS NULL THEN 'coin' ELSE 'token' END,'ui_multiplier',null,
  'token_id',a.token_id::text,'token',t.item)
  ORDER BY (a.contract IS NOT NULL),a.address,a.contract,a.token_id)
 FROM checked a LEFT JOIN explorer_tokens t ON t.contract=a.contract
),'[]'::jsonb)) FROM target
