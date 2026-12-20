-- Keep results by block hash. Canonical visibility is decided by canonical_transactions at read time.
CREATE TABLE state_change_blocks(
 block_hash bytea PRIMARY KEY REFERENCES blocks(hash),
 exact_coin boolean NOT NULL DEFAULT false
);
CREATE TABLE state_changes(
 block_hash bytea NOT NULL, tx_index integer NOT NULL,
 address evm_address NOT NULL, contract evm_address, token_id uint256,
 delta numeric NOT NULL CHECK(delta<>0), later_delta numeric NOT NULL DEFAULT 0,
 exact_after uint256, is_miner boolean NOT NULL,
 FOREIGN KEY(block_hash,tx_index) REFERENCES tx_inclusions(block_hash,tx_index),
 UNIQUE NULLS NOT DISTINCT(block_hash,tx_index,address,contract,token_id)
);
CREATE INDEX state_page ON state_changes(block_hash,tx_index,(contract IS NOT NULL),address,contract,token_id);
CREATE INDEX snapshot_block_asset ON balance_snapshots(block_hash,address,contract,token_id) INCLUDE(value);

-- Serialized against concurrent replay / trace completion for this block only.
-- A validated prestateTracer response supersedes reconstructed native rows, including an empty diff.
CREATE FUNCTION project_changes(h bytea, exact_rows jsonb DEFAULT NULL)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE authoritative boolean;
BEGIN
 PERFORM pg_advisory_xact_lock(hashtextextended(encode(h,'hex'),25));
 IF NOT EXISTS (SELECT FROM blocks WHERE hash=h AND canonical) THEN RETURN; END IF;
 INSERT INTO state_change_blocks VALUES(h,exact_rows IS NOT NULL)
 ON CONFLICT(block_hash) DO UPDATE SET exact_coin=state_change_blocks.exact_coin OR excluded.exact_coin
 RETURNING exact_coin INTO authoritative;
 DELETE FROM state_changes WHERE block_hash=h AND (contract IS NOT NULL OR NOT authoritative OR exact_rows IS NOT NULL);
 IF exact_rows IS NOT NULL THEN
  INSERT INTO state_changes(block_hash,tx_index,address,delta,exact_after,is_miner)
  SELECT h,x.pos,decode(x.addr,'hex'),x.final_value-x.initial_value,x.final_value,
    coalesce(decode(x.addr,'hex')=b.miner,false)
  FROM jsonb_to_recordset(exact_rows) AS x(pos integer,addr text,initial_value numeric,final_value numeric)
  JOIN blocks b ON b.hash=h WHERE x.final_value<>x.initial_value;
 END IF;
 INSERT INTO state_changes(block_hash,tx_index,address,contract,token_id,delta,later_delta,is_miner)
 WITH tx AS MATERIALIZED (
  SELECT i.tx_index pos,t.from_address src,coalesce(t.to_address,r.contract_address) dst,t.value,
    r.status IS DISTINCT FROM 0 ok,b.miner,r.gas_used gas,
    coalesce(r.effective_gas_price,t.gas_price) price,coalesce(b.base_fee,0) base
  FROM tx_inclusions i JOIN transactions t USING(tx_hash) JOIN receipts r USING(block_hash,tx_index)
  JOIN blocks b ON b.hash=i.block_hash WHERE i.block_hash=h
 ), flows AS (
  SELECT pos,v.addr,NULL::bytea contract,NULL::numeric token_id,v.amount,coalesce(v.addr=miner,false) miner
  FROM tx CROSS JOIN LATERAL (VALUES
   (src,-gas*price),(miner,gas*greatest(price-base,0)),
   (src,CASE WHEN ok THEN -value END),(dst,CASE WHEN ok THEN value END)
  ) v(addr,amount) WHERE NOT authoritative
  UNION ALL
  SELECT pos,v.addr,NULL,NULL,v.amount,coalesce(v.addr=miner,false)
  FROM tx JOIN internal_transactions i ON i.block_hash=h AND i.tx_index=pos
  CROSS JOIN LATERAL (VALUES(i.from_address,-i.value),(i.to_address,i.value)) v(addr,amount)
  WHERE NOT authoritative AND ok AND i.error IS NULL AND i.value>0
   AND upper(i.kind) IN ('CALL','CREATE','CREATE2','SELFDESTRUCT','SUICIDE')
  UNION ALL
  SELECT pos,v.addr,t.contract,CASE WHEN t.standard='ERC-1155' THEN t.token_id END,v.amount,false
  FROM tx JOIN token_transfers t ON t.block_hash=h AND t.tx_index=pos
  CROSS JOIN LATERAL (VALUES(t.sender,-t.amount),(t.recipient,t.amount)) v(addr,amount)
  WHERE ok AND v.addr<>decode(repeat('00',20),'hex')
 ), net AS (
  SELECT pos,addr,contract,token_id,sum(amount) delta,bool_or(miner) miner
  FROM flows WHERE addr IS NOT NULL AND amount<>0
  GROUP BY pos,addr,contract,token_id HAVING sum(amount)<>0
 )
 SELECT h,pos,addr,contract,token_id,delta,coalesce(sum(delta) OVER(
  PARTITION BY addr,contract,token_id ORDER BY pos ROWS BETWEEN 1 FOLLOWING AND UNBOUNDED FOLLOWING),0),miner
 FROM net;
END $$;
REVOKE ALL ON FUNCTION project_changes(bytea,jsonb) FROM PUBLIC;

-- Historical work is resumable through normal job leases. Reuse existing balance snapshots as they arrive.
INSERT INTO jobs(kind,block_hash,object_key,epoch)
 SELECT 'state_changes',hash,hash,epoch FROM blocks CROSS JOIN chain_state
 WHERE canonical AND tx_count>0 ORDER BY height DESC ON CONFLICT DO NOTHING;
INSERT INTO jobs(kind,block_hash,object_key,epoch)
 SELECT DISTINCT ON (t.contract) 'nft_metadata',t.block_hash,t.contract::bytea||
  CASE WHEN t.standard='ERC-721' THEN decode('01','hex') ELSE decode('02','hex') END,c.epoch
 FROM token_transfers t JOIN blocks b ON b.hash=t.block_hash CROSS JOIN chain_state c
 WHERE b.canonical AND t.standard IN ('ERC-721','ERC-1155')
 ORDER BY t.contract,b.height DESC ON CONFLICT DO NOTHING;
