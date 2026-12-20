-- Reward amounts are wei integers, matching official block and Etherscan responses.
CREATE OR REPLACE FUNCTION block_reward_parts(h bytea) RETURNS jsonb
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
 SELECT jsonb_build_object(
  'static_reward', trunc(block_static_reward(b.height))::text,
  'transaction_fees', trunc(fees.total)::text,
  'burnt_fees', CASE WHEN cfg.miner_gets_burnt_fees OR b.base_fee IS NULL THEN '0' ELSE trunc(coalesce(b.base_fee,0)*b.gas_used)::text END,
  'uncle_count', uncles.n,
  'uncle_reward', trunc(block_static_reward(b.height)/32*uncles.n)::text,
  'miner_reward', trunc(
    block_static_reward(b.height)
    + CASE WHEN cfg.miner_gets_fees THEN fees.total ELSE 0 END
    - CASE WHEN cfg.miner_gets_fees AND NOT cfg.miner_gets_burnt_fees AND b.base_fee IS NOT NULL THEN coalesce(b.base_fee,0)*b.gas_used ELSE 0 END
    + block_static_reward(b.height)/32*uncles.n
  )::text
 )
 FROM blocks b
 CROSS JOIN chain_reward_config cfg
 CROSS JOIN LATERAL (
  SELECT coalesce(sum(r.gas_used*coalesce(r.effective_gas_price,t.gas_price)),0) total
  FROM receipts r JOIN tx_inclusions i USING(block_hash,tx_index) JOIN transactions t USING(tx_hash)
  WHERE r.block_hash=b.hash
 ) fees
 CROSS JOIN LATERAL (
  SELECT CASE WHEN jsonb_typeof(b.extra->'uncles')='array' THEN jsonb_array_length(b.extra->'uncles')
   ELSE (SELECT count(*) FROM uncle_headers u WHERE u.inclusion_hash=b.hash) END AS n
 ) uncles
 WHERE b.hash=h
$$;
REVOKE ALL ON FUNCTION block_reward_parts(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION block_reward_parts(bytea) TO chainloom_api;
