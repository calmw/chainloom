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
