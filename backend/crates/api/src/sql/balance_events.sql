-- Each API consumes the transactions that became visible between two snapshots.
-- A late commit can have a smaller sequence ID than another transaction.
WITH batch AS MATERIALIZED (
 SELECT id,topic,event,payload,decode(substr(payload->>'address',3),'hex') addr,
  decode(substr(payload->>'contract',3),'hex') contract
 FROM chain_events
 WHERE writer>=pg_snapshot_xmin($1::text::pg_snapshot)
 AND writer<pg_snapshot_xmax($2::text::pg_snapshot)
 AND NOT pg_visible_in_snapshot(writer,$1::text::pg_snapshot)
 AND pg_visible_in_snapshot(writer,$2::text::pg_snapshot) AND id>$3
 ORDER BY id LIMIT 64
), changes AS (
 SELECT DISTINCT ON (topic,event,contract) * FROM batch ORDER BY topic,event,contract,id DESC
), latest AS (
 SELECT c.*,b.value,b.block_height,b.block_hash,t.standard
 FROM changes c LEFT JOIN address_current_balances b ON c.event='coin_balance' AND b.address=c.addr
 LEFT JOIN explorer_tokens t ON t.contract=c.contract
), groups AS (
 SELECT DISTINCT ON(topic,event,standard) * FROM latest ORDER BY topic,event,standard,id DESC
)
SELECT (SELECT max(id) FROM batch),g.topic,g.event,
 CASE WHEN g.event='coin_balance' THEN jsonb_build_object(
  'value',coalesce(g.value,0)::text,'block_number',coalesce(g.block_height,0),
  'block_hash',cl_hex(g.block_hash),'exchange_rate',coalesce((SELECT coin_price::text FROM market_quotes),(SELECT closing_price::text FROM native_market_history
   WHERE day BETWEEN (now() AT TIME ZONE 'UTC')::date-1 AND (now() AT TIME ZONE 'UTC')::date ORDER BY day DESC LIMIT 1)))
 ELSE jsonb_build_object('standard',g.standard,'block_number',coalesce((SELECT max(cur.block_height) FROM token_current_balances cur
    WHERE cur.address=g.addr AND cur.contract=g.contract),0),
  'items',coalesce((SELECT jsonb_agg(x.item) FROM (
    SELECT jsonb_build_object('token',t.item,'value',b.value::text,'token_id',b.token_id::text,'token_instance',null) item
    FROM token_current_balances b JOIN explorer_tokens t USING(contract)
    WHERE b.address=g.addr AND b.value>0 AND t.standard=g.standard
    ORDER BY b.contract,b.token_id LIMIT 51
  ) x),'[]'::jsonb)) END
FROM groups g ORDER BY g.id
