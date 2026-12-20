-- Roll back later net flows from the end-of-block snapshot. Only the
-- requested transaction and its suffix can affect that answer.
 WITH tx AS MATERIALIZED (
  SELECT i.tx_index pos,t.from_address src,coalesce(t.to_address,r.contract_address) dst,t.value,
    r.status IS DISTINCT FROM 0 ok,b.miner,r.gas_used gas,
    coalesce(r.effective_gas_price,t.gas_price) price,coalesce(b.base_fee,0) base
  FROM tx_inclusions i JOIN transactions t USING(tx_hash) JOIN receipts r USING(block_hash,tx_index)
  JOIN blocks b ON b.hash=i.block_hash WHERE i.block_hash=$1 AND i.tx_index >= $4
 ), flows AS (
  SELECT pos,v.addr,NULL::bytea contract,NULL::numeric token_id,v.amount,coalesce(v.addr=miner,false) miner
  FROM tx CROSS JOIN LATERAL (VALUES
   (src,-gas*price),(miner,CASE WHEN $6 THEN gas*greatest(price-base,0) END),
   (src,CASE WHEN ok THEN -value END),(dst,CASE WHEN ok THEN value END)
  ) v(addr,amount) WHERE NOT $5
  UNION ALL
  SELECT pos,v.addr,NULL,NULL,v.amount,coalesce(v.addr=miner,false)
  FROM tx JOIN internal_transactions i ON i.block_hash=$1 AND i.tx_index=pos
  CROSS JOIN LATERAL (VALUES(i.from_address,-i.value),(i.to_address,i.value)) v(addr,amount)
  WHERE NOT $5 AND ok AND i.error IS NULL AND i.value>0
   AND upper(i.kind) IN ('CALL','CREATE','CREATE2','SELFDESTRUCT','SUICIDE')
  UNION ALL
  SELECT pos,v.addr,t.contract,CASE WHEN t.standard='ERC-1155' THEN t.token_id END,v.amount,false
  FROM tx JOIN token_transfers t ON t.block_hash=$1 AND t.tx_index=pos
  CROSS JOIN LATERAL (VALUES(t.sender,-t.amount),(t.recipient,t.amount)) v(addr,amount)
  WHERE ok AND v.addr<>decode(repeat('00',20),'hex')
 ), net AS (
  SELECT pos,addr,contract,token_id,sum(amount) delta,bool_or(miner) miner
  FROM flows WHERE addr IS NOT NULL AND amount<>0
  GROUP BY pos,addr,contract,token_id HAVING sum(amount)<>0
 )
, changes AS (
 SELECT $1::bytea block_hash,pos tx_index,addr address,contract,token_id,delta,
   coalesce(sum(delta) OVER (PARTITION BY addr,contract,token_id ORDER BY pos
     ROWS BETWEEN 1 FOLLOWING AND UNBOUNDED FOLLOWING),0) later_delta,
   NULL::numeric exact_after,miner is_miner
 FROM net
 UNION ALL
 SELECT block_hash,tx_index,address,contract,token_id,delta,later_delta,exact_after,is_miner
 FROM state_changes WHERE $5 AND block_hash=$1 AND tx_index=$4 AND contract IS NULL
), page AS MATERIALIZED (
 SELECT * FROM changes WHERE tx_index=$4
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
SELECT jsonb_build_object('items',coalesce((
 SELECT jsonb_agg(jsonb_build_object('address',cl_address(a.address),'is_miner',a.is_miner,
  'balance_before',CASE WHEN valid THEN (ending-delta)::text END,
  'balance_after',CASE WHEN valid THEN ending::text END,'change',delta::text,
  'type',CASE WHEN a.contract IS NULL THEN 'coin' ELSE 'token' END,'ui_multiplier',null,
  'token_id',a.token_id::text,'token',t.item)
  ORDER BY (a.contract IS NOT NULL),a.address,a.contract,a.token_id)
 FROM checked a LEFT JOIN explorer_tokens t ON t.contract=a.contract
),'[]'::jsonb))
