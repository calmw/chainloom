-- Use the current block end first, then the canonical parent plus the prefix.
 WITH tx AS MATERIALIZED (
  SELECT i.tx_index pos,t.from_address src,coalesce(t.to_address,r.contract_address) dst,t.value,
    r.status IS DISTINCT FROM 0 ok,b.miner,r.gas_used gas,
    coalesce(r.effective_gas_price,t.gas_price) price,coalesce(b.base_fee,0) base
  FROM tx_inclusions i JOIN transactions t USING(tx_hash) JOIN receipts r USING(block_hash,tx_index)
  JOIN blocks b ON b.hash=i.block_hash WHERE i.block_hash=$1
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
  UNION ALL
  SELECT pos,src,NULL,NULL,-receipt_blob_fee(r.extra),false
  FROM tx JOIN receipts r ON r.block_hash=$1 AND r.tx_index=pos
  WHERE receipt_blob_fee(r.extra)>0
  UNION ALL
  SELECT (SELECT max(pos) FROM tx),w.address,NULL,NULL,w.amount_wei,coalesce(w.address=(SELECT miner FROM tx LIMIT 1),false)
  FROM withdrawals w WHERE w.block_hash=$1 AND EXISTS(SELECT FROM tx)
  UNION ALL
  SELECT (SELECT max(pos) FROM tx),s.address,s.contract,s.token_id,s.value-prev.value,false
  FROM balance_snapshots s
  JOIN balance_snapshots prev ON prev.block_hash=$8 AND prev.address=s.address
   AND prev.contract IS NOT DISTINCT FROM s.contract AND prev.token_id IS NOT DISTINCT FROM s.token_id
  WHERE $8 IS NOT NULL AND s.block_hash=$1 AND s.contract IS NOT NULL AND s.value<>prev.value
   AND NOT EXISTS (SELECT FROM token_transfers t WHERE t.block_hash=$1 AND t.contract=s.contract
     AND (t.sender=s.address OR t.recipient=s.address) AND t.token_id IS NOT DISTINCT FROM s.token_id)
 ), net AS (
  SELECT pos,addr,contract,token_id,sum(amount) delta,bool_or(miner) miner
  FROM flows WHERE addr IS NOT NULL AND amount<>0
  GROUP BY pos,addr,contract,token_id HAVING sum(amount)<>0
 )
, changes AS (
 SELECT $1::bytea block_hash,pos tx_index,addr address,contract,token_id,delta,
   coalesce(sum(delta) OVER (PARTITION BY addr,contract,token_id ORDER BY pos
     ROWS BETWEEN 1 FOLLOWING AND UNBOUNDED FOLLOWING),0) later_delta,
   sum(delta) OVER (PARTITION BY addr,contract,token_id ORDER BY pos) through_delta,
   NULL::numeric exact_after,miner is_miner
 FROM net
 UNION ALL
 SELECT block_hash,tx_index,address,contract,token_id,delta,later_delta,NULL::numeric,exact_after,is_miner
 FROM state_changes WHERE $5 AND block_hash=$1 AND tx_index=$4 AND contract IS NULL
), page AS MATERIALIZED (
 SELECT * FROM changes WHERE tx_index=$4
 ORDER BY (contract IS NOT NULL),address,contract,token_id LIMIT $2 OFFSET $3
), anchors AS (
 SELECT p.*,b.value tail,prev.value head,
   p.contract IS NOT NULL OR (NOT p.is_miner AND $7 AND NOT EXISTS(
    SELECT FROM withdrawals w WHERE w.block_hash=p.block_hash AND w.address=p.address)) AS usable
 FROM page p
 LEFT JOIN balance_snapshots b ON b.block_hash=p.block_hash AND b.address=p.address
  AND b.contract IS NOT DISTINCT FROM p.contract AND b.token_id IS NOT DISTINCT FROM p.token_id
 LEFT JOIN balance_snapshots prev ON prev.block_hash=$8 AND prev.address=p.address
  AND prev.contract IS NOT DISTINCT FROM p.contract AND prev.token_id IS NOT DISTINCT FROM p.token_id
  AND b.value IS NULL AND p.exact_after IS NULL
), amounts AS (
 SELECT *,coalesce(exact_after,CASE WHEN usable THEN coalesce(tail-later_delta,head+through_delta) END) ending
 FROM anchors
), checked AS (
 SELECT *,ending>=0 AND ending-delta>=0 AND greatest(ending,ending-delta)<
  115792089237316195423570985008687907853269984665640564039457584007913129639936 AS valid
 FROM amounts
)
SELECT jsonb_build_object('missing',(
 SELECT jsonb_agg(jsonb_build_object('a',encode(address,'hex'),'c',encode(contract,'hex'),'tid',token_id::text))
 FROM checked WHERE tail IS NULL AND head IS NULL AND exact_after IS NULL AND usable
), 'items',coalesce((
 SELECT jsonb_agg(jsonb_build_object('address',cl_address(a.address),'is_miner',a.is_miner,
  'balance_before',CASE WHEN valid THEN (ending-delta)::text END,
  'balance_after',CASE WHEN valid THEN ending::text END,'change',delta::text,
  'type',CASE WHEN a.contract IS NULL THEN 'coin' ELSE 'token' END,'ui_multiplier',null,
  'token_id',a.token_id::text,'token',t.item)
  ORDER BY (a.contract IS NOT NULL),a.address,a.contract,a.token_id)
 FROM checked a LEFT JOIN explorer_tokens t ON t.contract=a.contract
),'[]'::jsonb))
