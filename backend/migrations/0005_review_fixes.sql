-- review_fixes (was 0019)

-- Review fixes: current balances, address stats, job scheduling, outbox events.

ALTER TABLE jobs ADD COLUMN IF NOT EXISTS priority smallint NOT NULL DEFAULT 50;
UPDATE jobs SET priority = CASE kind
 WHEN 'contract_code' THEN 100
 WHEN 'trace' THEN 80
 WHEN 'native_balance' THEN 60
 ELSE 50 END;
CREATE FUNCTION jobs_set_priority() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 NEW.priority := CASE NEW.kind
  WHEN 'contract_code' THEN 100
  WHEN 'trace' THEN 80
  WHEN 'native_balance' THEN 60
  ELSE 50 END;
 RETURN NEW;
END $$;
CREATE TRIGGER jobs_priority BEFORE INSERT ON jobs
 FOR EACH ROW EXECUTE FUNCTION jobs_set_priority();
DROP INDEX IF EXISTS jobs_due;
CREATE INDEX jobs_claim_queued ON jobs(priority DESC, retry_at, id) WHERE state='queued';
CREATE INDEX jobs_claim_expired ON jobs(lease_until, id) WHERE state='leased';
CREATE INDEX transactions_from ON transactions(from_address);

CREATE TABLE address_current_balances(
 address evm_address PRIMARY KEY REFERENCES addresses,
 value uint256 NOT NULL,
 block_height bigint NOT NULL,
 block_hash bytea NOT NULL REFERENCES blocks
);
CREATE TABLE token_current_balances(
 address evm_address NOT NULL REFERENCES addresses,
 contract evm_address NOT NULL REFERENCES token_registry,
 token_id uint256,
 value uint256 NOT NULL,
 block_height bigint NOT NULL,
 block_hash bytea NOT NULL REFERENCES blocks,
 UNIQUE NULLS NOT DISTINCT(address, contract, token_id)
);
CREATE INDEX token_current_rank ON token_current_balances(contract, value DESC, address, token_id);
CREATE INDEX token_current_holder ON token_current_balances(address, contract, token_id);
CREATE TABLE nft_current_owners(
 contract evm_address NOT NULL REFERENCES token_registry,
 token_id uint256 NOT NULL,
 owner evm_address REFERENCES addresses,
 block_height bigint NOT NULL,
 block_hash bytea NOT NULL REFERENCES blocks,
 PRIMARY KEY(contract, token_id)
);
CREATE TABLE token_holder_counts(
 contract evm_address PRIMARY KEY REFERENCES token_registry,
 holders bigint NOT NULL DEFAULT 0,
 updated_at timestamptz NOT NULL DEFAULT now(),
 version bigint NOT NULL DEFAULT 0
);
CREATE TABLE address_statistics(
 address evm_address PRIMARY KEY REFERENCES addresses,
 transactions_count bigint NOT NULL DEFAULT 0,
 gas_usage_count numeric NOT NULL DEFAULT 0,
 token_transfers_count bigint NOT NULL DEFAULT 0,
 token_balances_count bigint NOT NULL DEFAULT 0,
 internal_transactions_count bigint NOT NULL DEFAULT 0,
 logs_count bigint NOT NULL DEFAULT 0,
 withdrawals_count bigint NOT NULL DEFAULT 0,
 validations_count bigint NOT NULL DEFAULT 0,
 updated_at timestamptz NOT NULL DEFAULT now(),
 version bigint NOT NULL DEFAULT 0
);
CREATE TABLE chain_events(
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
 topic text NOT NULL,
 event text NOT NULL,
 payload jsonb NOT NULL,
 created_at timestamptz NOT NULL DEFAULT now(),
 published_at timestamptz
);
CREATE INDEX chain_events_pending ON chain_events(id) WHERE published_at IS NULL;

CREATE FUNCTION refresh_current_balance(p_address bytea, p_contract bytea, p_token_id numeric)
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
   ON CONFLICT(address) DO UPDATE SET value=EXCLUDED.value, block_height=EXCLUDED.block_height, block_hash=EXCLUDED.block_hash;
  END IF;
 ELSE
  IF rec IS NULL THEN
   DELETE FROM token_current_balances
   WHERE address=p_address AND contract=p_contract AND token_id IS NOT DISTINCT FROM p_token_id;
  ELSE
   INSERT INTO token_current_balances(address,contract,token_id,value,block_height,block_hash)
   VALUES(p_address, p_contract, p_token_id, rec.value, rec.height, rec.block_hash)
   ON CONFLICT (address, contract, token_id) DO UPDATE
   SET value=EXCLUDED.value, block_height=EXCLUDED.block_height, block_hash=EXCLUDED.block_hash;
  END IF;
  INSERT INTO token_holder_counts(contract, holders, updated_at, version)
  VALUES(p_contract, (SELECT count(DISTINCT address) FROM token_current_balances WHERE contract=p_contract AND value>0), now(), 1)
  ON CONFLICT(contract) DO UPDATE SET holders=EXCLUDED.holders, updated_at=now(), version=token_holder_counts.version+1;
  INSERT INTO address_statistics(address, token_balances_count, updated_at, version)
  VALUES(p_address, (SELECT count(*) FROM token_current_balances WHERE address=p_address AND value>0), now(), 1)
  ON CONFLICT(address) DO UPDATE SET token_balances_count=EXCLUDED.token_balances_count, updated_at=now(), version=address_statistics.version+1;
 END IF;
END $$;

CREATE FUNCTION apply_balance_snapshot() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT FROM blocks WHERE hash=NEW.block_hash AND canonical) THEN
  PERFORM refresh_current_balance(NEW.address, NEW.contract, NEW.token_id);
  INSERT INTO chain_events(topic, event, payload)
  VALUES(
   'addresses:0x'||encode(NEW.address,'hex'),
   CASE WHEN NEW.contract IS NULL THEN 'coin_balance' ELSE 'token_balance' END,
   jsonb_build_object('address','0x'||encode(NEW.address,'hex'),'contract',CASE WHEN NEW.contract IS NULL THEN NULL ELSE '0x'||encode(NEW.contract,'hex') END,
    'token_id', NEW.token_id::text, 'value', NEW.value::text, 'block_number', NEW.height, 'snapshot_id', NEW.id)
  );
  PERFORM pg_notify('chain_events', NEW.id::text);
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER balance_current AFTER INSERT ON balance_snapshots
 FOR EACH ROW EXECUTE FUNCTION apply_balance_snapshot();

CREATE FUNCTION refresh_block_balances() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE rec record;
BEGIN
 IF NEW.canonical IS DISTINCT FROM OLD.canonical THEN
  FOR rec IN SELECT DISTINCT address, contract, token_id FROM balance_snapshots WHERE block_hash=NEW.hash LOOP
   PERFORM refresh_current_balance(rec.address, rec.contract, rec.token_id);
  END LOOP;
 END IF;
 RETURN NEW;
END $$;

CREATE FUNCTION rebuild_current_balances() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 DELETE FROM address_current_balances;
 DELETE FROM token_current_balances;
 INSERT INTO address_current_balances(address,value,block_height,block_hash)
 SELECT DISTINCT ON (s.address) s.address, s.value, s.height, s.block_hash
 FROM balance_snapshots s JOIN blocks b ON b.hash=s.block_hash AND b.canonical
 WHERE s.contract IS NULL
 ORDER BY s.address, s.height DESC;
 INSERT INTO token_current_balances(address,contract,token_id,value,block_height,block_hash)
 SELECT DISTINCT ON (s.address,s.contract,s.token_id) s.address, s.contract, s.token_id, s.value, s.height, s.block_hash
 FROM balance_snapshots s JOIN blocks b ON b.hash=s.block_hash AND b.canonical
 WHERE s.contract IS NOT NULL
 ORDER BY s.address, s.contract, s.token_id, s.height DESC;
 DELETE FROM token_holder_counts;
 INSERT INTO token_holder_counts(contract, holders)
 SELECT contract, count(DISTINCT address) FROM token_current_balances WHERE value>0 GROUP BY contract;
END $$;

CREATE FUNCTION rebuild_nft_owners() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 DELETE FROM nft_current_owners;
 INSERT INTO nft_current_owners(contract, token_id, owner, block_height, block_hash)
 SELECT contract, token_id, owner, source_height, source_block FROM token_instances;
END $$;

CREATE FUNCTION rebuild_address_statistics() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 DELETE FROM address_statistics;
 INSERT INTO address_statistics(
  address, transactions_count, gas_usage_count, token_transfers_count, token_balances_count,
  internal_transactions_count, logs_count, withdrawals_count, validations_count
 )
 SELECT a.address,
  (SELECT count(*) FROM address_txs x JOIN blocks b ON b.hash=x.block_hash WHERE b.canonical AND x.address=a.address),
  (SELECT coalesce(sum(r.gas_used),0) FROM receipts r JOIN canonical_transactions i USING(block_hash,tx_index) JOIN transactions t USING(tx_hash) WHERE t.from_address=a.address),
  (SELECT count(*) FROM explorer_transfers WHERE sender=a.address OR recipient=a.address),
  (SELECT count(*) FROM token_current_balances WHERE address=a.address AND value>0),
  (SELECT count(*) FROM explorer_internal WHERE from_address=a.address OR to_address=a.address),
  (SELECT count(*) FROM explorer_logs WHERE emitter=a.address),
  (SELECT count(*) FROM explorer_withdrawals WHERE address=a.address),
  (SELECT count(*) FROM blocks WHERE canonical AND miner=a.address)
 FROM addresses a;
END $$;

CREATE TRIGGER blocks_balance_refresh AFTER UPDATE OF canonical ON blocks
 FOR EACH ROW EXECUTE FUNCTION refresh_block_balances();
CREATE FUNCTION rebuild_stats_after_canonical() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM rebuild_address_statistics();
 RETURN NULL;
END $$;
CREATE TRIGGER blocks_stats_refresh AFTER UPDATE OF canonical ON blocks
 FOR EACH STATEMENT EXECUTE FUNCTION rebuild_stats_after_canonical();

CREATE FUNCTION ensure_address_stats(p bytea) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO addresses(address) VALUES(p) ON CONFLICT DO NOTHING;
 INSERT INTO address_statistics(address) VALUES(p) ON CONFLICT DO NOTHING;
END $$;
CREATE FUNCTION bump_address_tx_stats() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE gas numeric;
BEGIN
 PERFORM ensure_address_stats(NEW.address);
 UPDATE address_statistics SET transactions_count=transactions_count+1, updated_at=now(), version=version+1
 WHERE address=NEW.address;
 IF NEW.roles & 1 = 1 THEN
  SELECT r.gas_used INTO gas FROM receipts r WHERE r.block_hash=NEW.block_hash AND r.tx_index=NEW.tx_index;
  UPDATE address_statistics SET gas_usage_count=gas_usage_count+coalesce(gas,0), updated_at=now(), version=version+1
  WHERE address=NEW.address;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER address_txs_stats AFTER INSERT ON address_txs
 FOR EACH ROW EXECUTE FUNCTION bump_address_tx_stats();
CREATE FUNCTION bump_transfer_stats() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM ensure_address_stats(NEW.sender);
 PERFORM ensure_address_stats(NEW.recipient);
 UPDATE address_statistics SET token_transfers_count=token_transfers_count+1, updated_at=now(), version=version+1
 WHERE address IN (NEW.sender, NEW.recipient);
 RETURN NEW;
END $$;
CREATE TRIGGER transfers_stats AFTER INSERT ON token_transfers
 FOR EACH ROW EXECUTE FUNCTION bump_transfer_stats();
CREATE FUNCTION bump_log_stats() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM ensure_address_stats(NEW.emitter);
 UPDATE address_statistics SET logs_count=logs_count+1, updated_at=now(), version=version+1 WHERE address=NEW.emitter;
 RETURN NEW;
END $$;
CREATE TRIGGER logs_stats AFTER INSERT ON logs FOR EACH ROW EXECUTE FUNCTION bump_log_stats();
CREATE FUNCTION bump_internal_stats() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.from_address IS NOT NULL THEN
  PERFORM ensure_address_stats(NEW.from_address);
  UPDATE address_statistics SET internal_transactions_count=internal_transactions_count+1, updated_at=now(), version=version+1
  WHERE address=NEW.from_address;
 END IF;
 IF NEW.to_address IS NOT NULL AND NEW.to_address IS DISTINCT FROM NEW.from_address THEN
  PERFORM ensure_address_stats(NEW.to_address);
  UPDATE address_statistics SET internal_transactions_count=internal_transactions_count+1, updated_at=now(), version=version+1
  WHERE address=NEW.to_address;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER internals_stats AFTER INSERT ON internal_transactions
 FOR EACH ROW EXECUTE FUNCTION bump_internal_stats();
CREATE FUNCTION bump_withdrawal_stats() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM ensure_address_stats(NEW.address);
 UPDATE address_statistics SET withdrawals_count=withdrawals_count+1, updated_at=now(), version=version+1 WHERE address=NEW.address;
 RETURN NEW;
END $$;
CREATE TRIGGER withdrawals_stats AFTER INSERT ON withdrawals
 FOR EACH ROW EXECUTE FUNCTION bump_withdrawal_stats();
CREATE FUNCTION bump_miner_stats() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.canonical AND NEW.miner IS NOT NULL THEN
  PERFORM ensure_address_stats(NEW.miner);
  UPDATE address_statistics SET validations_count=validations_count+1, updated_at=now(), version=version+1 WHERE address=NEW.miner;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER blocks_miner_stats AFTER INSERT ON blocks
 FOR EACH ROW EXECUTE FUNCTION bump_miner_stats();

SELECT rebuild_current_balances();
SELECT rebuild_nft_owners();
SELECT rebuild_address_statistics();

DROP VIEW explorer_instances;
DROP VIEW explorer_transfers;
DROP VIEW explorer_tokens;
DROP VIEW current_balances;
CREATE VIEW current_balances AS
 SELECT NULL::bigint AS id, address, NULL::evm_address AS contract, NULL::uint256 AS token_id,
  block_hash, block_height AS height, value, NULL::timestamptz AS fetched_at
 FROM address_current_balances
 UNION ALL
 SELECT NULL::bigint, address, contract, token_id, block_hash, block_height, value, NULL::timestamptz
 FROM token_current_balances;

CREATE VIEW explorer_tokens AS
SELECT s.contract,s.standard,t.name,t.symbol,jsonb_build_object('address_hash',cl_hex(s.contract),'type',s.standard,
 'name',t.name,'symbol',t.symbol,'decimals',t.decimals::text,'total_supply',t.total_supply::text,
 'exchange_rate',null,'icon_url',null,'circulating_market_cap',null,'volume_24h',null,
 'holders_count',coalesce((SELECT holders FROM token_holder_counts WHERE contract=s.contract),0)::text) item
FROM (SELECT DISTINCT ON (contract) contract,standard FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash
 WHERE b.canonical ORDER BY contract,b.height DESC,tx_index DESC,log_index DESC) s LEFT JOIN tokens t USING(contract);
CREATE VIEW explorer_transfers AS
SELECT x.block_hash,x.tx_index,x.log_index,x.batch_index,x.contract,x.sender,x.recipient,x.token_id,x.amount,x.standard,
 b.height,b.timestamp,i.tx_hash,jsonb_build_object(
 'block_hash',cl_hex(b.hash),'block_number',b.height,'timestamp',b.timestamp,'transaction_hash',cl_hex(i.tx_hash),
 'log_index',x.log_index,'batch_index',x.batch_index,'transaction_index',x.tx_index,'from',cl_address(sender),'to',cl_address(recipient),'token',t.item,
 'type',CASE WHEN sender=decode(repeat('00',20),'hex') THEN 'token_minting'
 WHEN recipient=decode(repeat('00',20),'hex') THEN 'token_burning' ELSE 'token_transfer' END,
 'total',jsonb_build_object('value',amount::text,'token_id',token_id::text,'decimals',t.item->'decimals'),
 'method',null) item
FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash AND b.canonical
JOIN canonical_transactions i USING(block_hash,tx_index) JOIN explorer_tokens t USING(contract);
CREATE VIEW explorer_instances AS
WITH ids AS (
 SELECT contract,token_id,owner,true AS is_unique FROM token_instances
 UNION ALL
 SELECT DISTINCT contract,token_id,NULL::bytea,false FROM token_transfers t JOIN blocks b ON b.hash=t.block_hash
 WHERE canonical AND standard='ERC-1155'
)
SELECT ids.*,jsonb_build_object('id',token_id::text,'owner',cl_address(owner),'token',t.item,
 'metadata',d.metadata,'token_uri',d.uri,'is_unique',is_unique,'image_url',
 CASE WHEN EXISTS(SELECT FROM nft_images m WHERE m.contract=d.contract AND m.token_id=d.token_id AND m.block_hash=d.block_hash) THEN '/api/v2/tokens/0x'||encode(ids.contract,'hex')||'/instances/'||ids.token_id::text||'/image' WHEN d.metadata->>'image' ~ '^https?://' THEN d.metadata->>'image' END) item
FROM ids JOIN explorer_tokens t USING(contract) LEFT JOIN current_nft_documents d USING(contract,token_id);

CREATE OR REPLACE FUNCTION rewind_chain(ancestor bigint) RETURNS void LANGUAGE plpgsql AS $$
DECLARE anchor bytea;
BEGIN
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
 PERFORM rebuild_current_balances();
 PERFORM rebuild_nft_owners();
 PERFORM rebuild_address_statistics();
END $$;
