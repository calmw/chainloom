-- Merged: 0022_balance_projection.sql 0023_code_discovery.sql 0024_secondary_market.sql 0025_state_changes.sql

-- >>> 0022_balance_projection.sql
-- One-time repair under the migration transaction. Do not run alongside imports.
LOCK TABLE blocks,balance_snapshots,chain_events IN SHARE ROW EXCLUSIVE MODE;
DROP TRIGGER blocks_stats_refresh ON blocks;
DROP FUNCTION rebuild_stats_after_canonical();
SELECT rebuild_current_balances();
SELECT rebuild_nft_owners();
SELECT rebuild_address_statistics();

-- A holder may have several ERC-1155 IDs. Serialize transitions per wallet+contract.
CREATE TABLE positive_slots(
 address evm_address, contract evm_address, slots bigint NOT NULL CHECK(slots>=0),
 PRIMARY KEY(address,contract)
);
INSERT INTO positive_slots SELECT address,contract,count(*) FROM token_current_balances
 WHERE value>0 GROUP BY address,contract;

-- Each API tracks its own previous MVCC snapshot. Sequence order is not commit order.
ALTER TABLE chain_events ADD COLUMN writer xid8;
ALTER TABLE chain_events ALTER COLUMN writer SET DEFAULT pg_current_xact_id();
CREATE INDEX chain_events_writer ON chain_events(writer);
CREATE INDEX chain_events_age ON chain_events(created_at);
DROP INDEX chain_events_pending;

CREATE FUNCTION balance_changed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
 r record; delta integer; n bigint; c bytea; tid numeric;
BEGIN
 IF TG_OP='DELETE' THEN r:=OLD; ELSE r:=NEW; END IF;
 IF TG_TABLE_NAME='token_current_balances' THEN
  c:=r.contract; tid:=r.token_id;
  delta:=(CASE WHEN TG_OP<>'DELETE' AND NEW.value>0 THEN 1 ELSE 0 END)
        -(CASE WHEN TG_OP<>'INSERT' AND OLD.value>0 THEN 1 ELSE 0 END);
  IF delta<>0 THEN
   IF delta=1 THEN
    INSERT INTO positive_slots VALUES(r.address,c,1)
    ON CONFLICT(address,contract) DO UPDATE SET slots=positive_slots.slots+1 RETURNING slots INTO n;
   ELSE
    UPDATE positive_slots SET slots=slots-1 WHERE address=r.address AND contract=c RETURNING slots INTO STRICT n;
   END IF;
   IF (n=1 AND delta=1) OR n=0 THEN
    INSERT INTO token_holder_counts(contract,holders) VALUES(c,delta)
    ON CONFLICT(contract) DO UPDATE SET holders=token_holder_counts.holders+delta,
     version=token_holder_counts.version+1,updated_at=now();
   END IF;
   INSERT INTO address_statistics(address,token_balances_count) VALUES(r.address,delta)
   ON CONFLICT(address) DO UPDATE SET token_balances_count=address_statistics.token_balances_count+delta,
    version=address_statistics.version+1,updated_at=now();
  END IF;
 END IF;
 INSERT INTO chain_events(topic,event,payload) VALUES(
  'addresses:0x'||encode(r.address,'hex'),CASE WHEN c IS NULL THEN 'coin_balance' ELSE 'token_balance' END,
  jsonb_build_object('address',cl_hex(r.address),'contract',cl_hex(c),'token_id',tid::text,
   'value',CASE WHEN TG_OP='DELETE' THEN '0' ELSE r.value::text END,
   'block_number',r.block_height,'block_hash',cl_hex(r.block_hash),'removed',TG_OP='DELETE'));
 RETURN NULL;
END $$;
CREATE TRIGGER native_changed AFTER INSERT OR UPDATE OR DELETE ON address_current_balances
 FOR EACH ROW EXECUTE FUNCTION balance_changed();
CREATE TRIGGER token_changed AFTER INSERT OR UPDATE OR DELETE ON token_current_balances
 FOR EACH ROW EXECUTE FUNCTION balance_changed();

CREATE OR REPLACE FUNCTION apply_balance_snapshot() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT FROM blocks WHERE hash=NEW.block_hash AND canonical) THEN RETURN NULL; END IF;
 IF NEW.contract IS NULL THEN
  INSERT INTO address_current_balances VALUES(NEW.address,NEW.value,NEW.height,NEW.block_hash)
  ON CONFLICT(address) DO UPDATE SET value=excluded.value,block_height=excluded.block_height,block_hash=excluded.block_hash
  WHERE address_current_balances.block_height<excluded.block_height;
 ELSE
  INSERT INTO token_current_balances VALUES(NEW.address,NEW.contract,NEW.token_id,NEW.value,NEW.height,NEW.block_hash)
  ON CONFLICT(address,contract,token_id) DO UPDATE SET value=excluded.value,block_height=excluded.block_height,block_hash=excluded.block_hash
  WHERE token_current_balances.block_height<excluded.block_height;
 END IF;
 RETURN NULL;
END $$;
CREATE OR REPLACE FUNCTION refresh_current_balance(p_address bytea, p_contract bytea, p_token_id numeric)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE rec record;
BEGIN
 SELECT s.value, s.height, s.block_hash INTO rec
 FROM balance_snapshots s JOIN blocks b ON b.hash=s.block_hash AND b.canonical
 WHERE s.address=p_address AND s.contract IS NOT DISTINCT FROM p_contract
  AND s.token_id IS NOT DISTINCT FROM p_token_id
 ORDER BY s.height DESC LIMIT 1;
 IF p_contract IS NULL THEN
  IF rec IS NULL THEN
   DELETE FROM address_current_balances WHERE address=p_address;
  ELSE
   INSERT INTO address_current_balances(address,value,block_height,block_hash)
   VALUES(p_address, rec.value, rec.height, rec.block_hash)
   ON CONFLICT(address) DO UPDATE SET value=EXCLUDED.value, block_height=EXCLUDED.block_height, block_hash=EXCLUDED.block_hash WHERE address_current_balances.block_hash<>excluded.block_hash;
  END IF;
 ELSE
  IF rec IS NULL THEN
   DELETE FROM token_current_balances
   WHERE address=p_address AND contract=p_contract AND token_id IS NOT DISTINCT FROM p_token_id;
  ELSE
   INSERT INTO token_current_balances(address,contract,token_id,value,block_height,block_hash)
   VALUES(p_address, p_contract, p_token_id, rec.value, rec.height, rec.block_hash)
   ON CONFLICT (address, contract, token_id) DO UPDATE
   SET value=EXCLUDED.value, block_height=EXCLUDED.block_height, block_hash=EXCLUDED.block_hash WHERE token_current_balances.block_hash<>excluded.block_hash;
  END IF;
 END IF;
END $$;

-- Apply only the facts in the block whose canonicality changed. No history-wide scans.
CREATE FUNCTION adjust_block_projections() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE d integer:=CASE WHEN NEW.canonical THEN 1 ELSE -1 END; k record;
BEGIN
 WITH changes AS (
  SELECT x.address a,1 tx,CASE WHEN x.roles&1=1 THEN coalesce(r.gas_used,0) ELSE 0 END gas,
    0 transfers,0 calls,0 logs_n,0 wd,0 mined FROM address_txs x LEFT JOIN receipts r USING(block_hash,tx_index)
    WHERE x.block_hash=NEW.hash
  UNION ALL SELECT v.a,0,0,1,0,0,0,0 FROM token_transfers t
    CROSS JOIN LATERAL (SELECT t.sender a UNION SELECT t.recipient) v WHERE t.block_hash=NEW.hash
  UNION ALL SELECT v.a,0,0,0,1,0,0,0 FROM internal_transactions i
    CROSS JOIN LATERAL (SELECT i.from_address a UNION SELECT i.to_address) v WHERE i.block_hash=NEW.hash
  UNION ALL SELECT emitter,0,0,0,0,1,0,0 FROM logs WHERE block_hash=NEW.hash
  UNION ALL SELECT address,0,0,0,0,0,1,0 FROM withdrawals WHERE block_hash=NEW.hash
  UNION ALL SELECT NEW.miner,0,0,0,0,0,0,1
 ), totals AS (
  SELECT a,sum(tx) tx,sum(gas) gas,sum(transfers) transfers,sum(calls) calls,sum(logs_n) logs_n,
   sum(wd) wd,sum(mined) mined FROM changes WHERE a IS NOT NULL GROUP BY a
 )
 UPDATE address_statistics s SET transactions_count=s.transactions_count+d*t.tx,
  gas_usage_count=s.gas_usage_count+d*t.gas,token_transfers_count=s.token_transfers_count+d*t.transfers,
  internal_transactions_count=s.internal_transactions_count+d*t.calls,logs_count=s.logs_count+d*t.logs_n,
  withdrawals_count=s.withdrawals_count+d*t.wd,validations_count=s.validations_count+d*t.mined,
  version=s.version+1,updated_at=now() FROM totals t WHERE s.address=t.a;
 FOR k IN SELECT DISTINCT contract,token_id FROM instance_snapshots WHERE source_block=NEW.hash LOOP
  DELETE FROM nft_current_owners WHERE contract=k.contract AND token_id=k.token_id;
  INSERT INTO nft_current_owners SELECT contract,token_id,owner,source_height,source_block
    FROM token_instances WHERE contract=k.contract AND token_id=k.token_id;
 END LOOP;
 RETURN NULL;
END $$;
CREATE TRIGGER block_projection_delta AFTER UPDATE OF canonical ON blocks
 FOR EACH ROW WHEN (NEW.canonical IS DISTINCT FROM OLD.canonical) EXECUTE FUNCTION adjust_block_projections();

CREATE FUNCTION update_nft_owner() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT FROM blocks WHERE hash=NEW.source_block AND canonical) THEN
  INSERT INTO nft_current_owners SELECT contract,token_id,owner,source_height,source_block
   FROM token_instances WHERE contract=NEW.contract AND token_id=NEW.token_id
  ON CONFLICT(contract,token_id) DO UPDATE SET owner=excluded.owner,block_height=excluded.block_height,block_hash=excluded.block_hash;
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER project_nft AFTER INSERT ON instance_snapshots FOR EACH ROW EXECUTE FUNCTION update_nft_owner();
CREATE OR REPLACE FUNCTION rewind_chain(ancestor bigint) RETURNS void LANGUAGE plpgsql AS $$
DECLARE anchor bytea;
BEGIN
 PERFORM pg_advisory_xact_lock(220022,1);
 SELECT hash INTO STRICT anchor FROM blocks WHERE height=ancestor AND canonical;
 UPDATE jobs SET state='cancelled',lease_token=NULL,lease_until=NULL
 WHERE block_hash IN (SELECT hash FROM blocks WHERE canonical AND height>ancestor);
 DELETE FROM canonical_transactions WHERE block_hash IN
  (SELECT hash FROM blocks WHERE canonical AND height>ancestor);
 UPDATE blocks SET canonical=false WHERE canonical AND height>ancestor;
 DELETE FROM coverage WHERE lo>ancestor;
 UPDATE coverage SET hi=ancestor,tip_hash=anchor WHERE hi>ancestor;
 DELETE FROM missing_ranges WHERE lo>ancestor;
 UPDATE chain_state SET live_height=ancestor,live_hash=anchor,observed_height=ancestor,
  observed_hash=anchor,complete_through=(SELECT hi FROM coverage WHERE lo=start_height),
  epoch=epoch+1,coverage_revision=coverage_revision+1,updated_at=now();
 UPDATE missing_ranges SET epoch=epoch+1,lease_token=NULL,lease_until=NULL;
 UPDATE jobs SET epoch=epoch+1,state='queued',lease_token=NULL,lease_until=NULL WHERE state IN ('leased','queued');
END $$;

-- >>> 0023_code_discovery.sql
-- An empty eth_getCode result is an observation, not a contract.
CREATE OR REPLACE VIEW current_contract_codes AS
 SELECT * FROM (
  SELECT DISTINCT ON(c.address) c.*,b.height
  FROM contract_codes c JOIN blocks b ON b.hash=c.block_hash AND b.canonical
  ORDER BY c.address,b.height DESC
 ) latest WHERE octet_length(runtime_code)>0;
CREATE INDEX code_probe_by_address ON jobs(object_key)
 WHERE kind='contract_code' AND state IN ('queued','leased','done');

CREATE FUNCTION discover_code(a bytea,h bytea,force_check boolean) RETURNS void
 LANGUAGE plpgsql AS $$
BEGIN
 IF a IS NULL OR (NOT force_check AND EXISTS(
  SELECT FROM jobs WHERE kind='contract_code' AND object_key=a AND state IN ('queued','leased','done')
 )) THEN RETURN; END IF;
 INSERT INTO addresses(address) VALUES(a) ON CONFLICT DO NOTHING;
 INSERT INTO jobs(kind,block_hash,object_key,epoch)
 SELECT 'contract_code',h,a,epoch FROM chain_state
 ON CONFLICT(kind,block_hash,object_key,handler_version) DO UPDATE
 SET state='queued',epoch=excluded.epoch,attempts=0,retry_at=now()
 WHERE jobs.state IN ('dead','cancelled');
END $$;

CREATE FUNCTION discover_trace_code() RETURNS trigger LANGUAGE plpgsql
 SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
 IF NEW.error IS NULL THEN
  PERFORM discover_code(NEW.to_address,NEW.block_hash,upper(NEW.kind) IN ('CREATE','CREATE2'));
 END IF;
 RETURN NULL;
END $$;
CREATE TRIGGER trace_code AFTER INSERT ON internal_transactions FOR EACH ROW EXECUTE FUNCTION discover_trace_code();

-- Probe previously observed targets and emitters at the current canonical head.
WITH candidates AS (
 SELECT t.to_address a FROM canonical_transactions i JOIN transactions t USING(tx_hash)
 UNION SELECT emitter FROM logs l JOIN blocks b ON b.hash=l.block_hash AND b.canonical
 UNION SELECT to_address FROM internal_transactions i JOIN blocks b ON b.hash=i.block_hash AND b.canonical
)
SELECT discover_code(a,live_hash,false) FROM candidates CROSS JOIN chain_state
 WHERE live_hash IS NOT NULL AND a IS NOT NULL;

-- >>> 0024_secondary_market.sql
-- A missing secondary asset must not fall back to the primary asset's prices.
CREATE TABLE secondary_market_history (LIKE native_market_history INCLUDING ALL);

-- >>> 0025_state_changes.sql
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
