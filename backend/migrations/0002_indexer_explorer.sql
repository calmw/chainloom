-- Merged: 0007_indexing.sql 0008_canonical_state.sql 0009_activity.sql 0010_explorer.sql

-- >>> 0007_indexing.sql
-- Only the session owning the chain writer advisory lock may mutate ranges.
CREATE FUNCTION publish_height(n bigint, parent bytea, tip bytea) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE gap missing_ranges%ROWTYPE; left_seg coverage%ROWTYPE; right_seg coverage%ROWTYPE;
BEGIN
 DELETE FROM missing_ranges WHERE int8range(lo,hi,'[]') @> n RETURNING * INTO gap;
 IF NOT FOUND THEN RAISE EXCEPTION 'height % not reserved',n; END IF;
 IF gap.lo<n THEN
  INSERT INTO missing_ranges SELECT gap.lo,n-1,gap.priority,gap.epoch,gap.lease_token,gap.lease_until,
    gap.attempts,gap.created_at,gap.retry_at,gap.paused,gap.last_error;
 END IF;
 IF gap.hi>n THEN
  INSERT INTO missing_ranges SELECT n+1,gap.hi,gap.priority,gap.epoch,gap.lease_token,gap.lease_until,
    gap.attempts,gap.created_at,gap.retry_at,gap.paused,gap.last_error;
 END IF;
 DELETE FROM coverage WHERE hi=n-1 RETURNING * INTO left_seg;
 DELETE FROM coverage WHERE lo=n+1 RETURNING * INTO right_seg;
 IF left_seg.tip_hash<>parent OR right_seg.parent_hash<>tip THEN
  RAISE EXCEPTION 'conflicting neighbor at height %',n;
 END IF;
 INSERT INTO coverage VALUES(coalesce(left_seg.lo,n),coalesce(right_seg.hi,n),
  coalesce(left_seg.parent_hash,parent),coalesce(right_seg.tip_hash,tip));
 UPDATE chain_state SET
  coverage_revision=coverage_revision+CASE WHEN live_height>n THEN 1 ELSE 0 END,
  live_hash=CASE WHEN live_height IS NULL OR n>live_height THEN tip ELSE live_hash END,
  live_height=greatest(n,live_height),
  complete_through=(SELECT hi FROM coverage WHERE lo=start_height),updated_at=now();
END $$;
CREATE INDEX coverage_high ON coverage(hi);

CREATE FUNCTION rewind_chain(ancestor bigint) RETURNS void LANGUAGE plpgsql AS $$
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
END $$;

-- >>> 0008_canonical_state.sql
-- Mutable projections cannot be safely updated by arrival time. Keep their provenance.
CREATE TABLE token_registry(contract evm_address PRIMARY KEY REFERENCES addresses);
INSERT INTO token_registry SELECT contract FROM tokens;
ALTER TABLE token_transfers DROP CONSTRAINT token_transfers_contract_fkey,
 ADD FOREIGN KEY(contract) REFERENCES token_registry;
ALTER TABLE balance_snapshots DROP CONSTRAINT balance_snapshots_contract_fkey,
 ADD FOREIGN KEY(contract) REFERENCES token_registry;
ALTER TABLE token_instances DROP CONSTRAINT token_instances_contract_fkey,
 ADD FOREIGN KEY(contract) REFERENCES token_registry;

ALTER TABLE tokens RENAME TO token_snapshots;
ALTER TABLE token_snapshots DROP CONSTRAINT tokens_pkey,
 ADD PRIMARY KEY(contract,source_block),
 ADD FOREIGN KEY(contract) REFERENCES token_registry;
ALTER TABLE token_instances RENAME TO instance_snapshots;
ALTER TABLE instance_snapshots DROP CONSTRAINT token_instances_pkey,
 ADD PRIMARY KEY(contract,token_id,source_block,tx_index,log_index,batch_index),
 ADD CHECK(tx_index>=0 AND log_index>=0 AND batch_index>=0);

CREATE VIEW tokens AS
 SELECT DISTINCT ON(t.contract) t.*,b.height AS source_height
 FROM token_snapshots t JOIN blocks b ON b.hash=t.source_block AND b.canonical
 ORDER BY t.contract,b.height DESC;
CREATE VIEW token_instances AS
 SELECT DISTINCT ON(t.contract,t.token_id) t.*,b.height AS source_height
 FROM instance_snapshots t JOIN blocks b ON b.hash=t.source_block AND b.canonical
 ORDER BY t.contract,t.token_id,b.height DESC,t.tx_index DESC,t.log_index DESC,t.batch_index DESC;
CREATE VIEW current_contract_codes AS
 SELECT DISTINCT ON(c.address) c.*,b.height
 FROM contract_codes c JOIN blocks b ON b.hash=c.block_hash AND b.canonical
 ORDER BY c.address,b.height DESC;
CREATE VIEW current_verifications AS
 SELECT v.*,c.block_hash,c.height FROM current_contract_codes c
 JOIN contract_verifications v USING(address,code_hash);
CREATE INDEX token_snapshot_block ON token_snapshots(source_block);
CREATE INDEX instance_snapshot_block ON instance_snapshots(source_block);
CREATE INDEX canonical_block_time ON blocks(timestamp) WHERE canonical;
-- A retry cannot silently mutate an already observed fact.
CREATE FUNCTION reject_snapshot_update() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 RAISE EXCEPTION 'immutable snapshot: %', TG_TABLE_NAME;
END $$;
CREATE TRIGGER immutable_balance BEFORE UPDATE ON balance_snapshots FOR EACH ROW EXECUTE FUNCTION reject_snapshot_update();
CREATE TRIGGER immutable_token BEFORE UPDATE ON token_snapshots FOR EACH ROW EXECUTE FUNCTION reject_snapshot_update();
CREATE TRIGGER immutable_instance BEFORE UPDATE ON instance_snapshots FOR EACH ROW EXECUTE FUNCTION reject_snapshot_update();
CREATE TRIGGER immutable_code BEFORE UPDATE ON contract_codes FOR EACH ROW EXECUTE FUNCTION reject_snapshot_update();

-- >>> 0009_activity.sql
ALTER TABLE token_transfers ADD COLUMN standard text CHECK(standard IN ('ERC-20','ERC-721','ERC-1155'));
CREATE INDEX transfers_by_asset ON token_transfers(contract,token_id,block_hash);
CREATE INDEX internal_sender ON internal_transactions(from_address,block_hash);
CREATE INDEX internal_recipient ON internal_transactions(to_address,block_hash);

-- >>> 0010_explorer.sql
-- Shared representations for the REST, socket and compatibility adapters.
CREATE FUNCTION cl_hex(bytea) RETURNS text LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
AS $$SELECT '0x'||encode($1,'hex')$$;
CREATE FUNCTION cl_address(bytea) RETURNS jsonb LANGUAGE sql STABLE STRICT AS $$
 SELECT jsonb_build_object('hash',cl_hex($1),'name',null,'implementations','[]'::jsonb,
 'is_contract',EXISTS(SELECT FROM current_contract_codes WHERE address=$1),
 'is_verified',EXISTS(SELECT FROM current_verifications WHERE address=$1),
 'private_tags','[]'::jsonb,'public_tags','[]'::jsonb,'watchlist_names','[]'::jsonb,
 'ens_domain_name',null,'metadata',null,'proxy_type',null,'is_scam',null)
$$;
CREATE VIEW explorer_blocks AS
SELECT b.*,jsonb_build_object(
 'height',height,'hash',cl_hex(hash),'parent_hash',cl_hex(parent_hash),'miner',cl_address(miner),
 'timestamp',timestamp,'size',size,'gas_limit',gas_limit::text,'gas_used',gas_used::text,
 'gas_used_percentage',coalesce(100*gas_used/nullif(gas_limit,0),0),
 'gas_target_percentage',coalesce(200*gas_used/nullif(gas_limit,0)-100,0),
 'base_fee_per_gas',base_fee::text,'burnt_fees',(base_fee*gas_used)::text,
 'nonce',extra->>'nonce','difficulty',extra->>'difficulty','total_difficulty',extra->>'totalDifficulty',
 'uncles_hashes',coalesce(extra->'uncles','[]'),'transactions_count',tx_count,'rewards','[]'::jsonb,
 'withdrawals_count',(SELECT count(*) FROM withdrawals WHERE block_hash=b.hash),
 'internal_transactions_count',(SELECT count(*) FROM internal_transactions WHERE block_hash=b.hash),
 'transaction_fees',(SELECT coalesce(sum(r.gas_used*coalesce(r.effective_gas_price,t.gas_price)),0)::text
 FROM receipts r JOIN tx_inclusions i USING(block_hash,tx_index) JOIN transactions t USING(tx_hash)
 WHERE r.block_hash=b.hash),'type',CASE WHEN canonical THEN 'block' ELSE 'reorg' END,
 'is_pending_update',false) AS item FROM blocks b;

CREATE VIEW explorer_txs AS
SELECT i.*,b.height,b.timestamp,t.from_address,t.to_address,r.contract_address,t.value,t.input,
 jsonb_build_object('hash',cl_hex(i.tx_hash),'block_number',b.height,'block_hash',cl_hex(i.block_hash),
 'position',i.tx_index,'timestamp',b.timestamp,'from',cl_address(t.from_address),'to',cl_address(t.to_address),
 'created_contract',cl_address(r.contract_address),'value',t.value::text,'nonce',t.nonce,'type',t.kind,
 'gas_limit',t.gas_limit::text,'gas_used',r.gas_used::text,'gas_price',coalesce(r.effective_gas_price,t.gas_price)::text,
 'max_fee_per_gas',t.max_fee_per_gas::text,'max_priority_fee_per_gas',t.max_priority_fee_per_gas::text,
 'base_fee_per_gas',b.base_fee::text,'transaction_burnt_fee',(r.gas_used*b.base_fee)::text,
 'fee',jsonb_build_object('type','actual','value',(r.gas_used*coalesce(r.effective_gas_price,t.gas_price))::text),
 'raw_input',cl_hex(t.input),'method',CASE WHEN length(t.input)>=4 THEN cl_hex(substring(t.input,1,4)) END,
 'decoded_input',null,'status',CASE WHEN r.status=0 THEN 'error' ELSE 'ok' END,
 'result',CASE WHEN r.status=0 THEN 'error' ELSE 'success' END,
 'confirmations',(SELECT live_height FROM chain_state)-b.height,'confirmation_duration','[]'::jsonb,
 'token_transfers','[]'::jsonb,'token_transfers_overflow',false,'authorization_list','[]'::jsonb,
 'transaction_types',ARRAY[CASE WHEN t.to_address IS NULL THEN 'contract_creation'
 WHEN length(t.input)>0 THEN 'contract_call' ELSE 'coin_transfer' END],
 'has_error_in_internal_transactions',EXISTS(SELECT FROM internal_transactions x WHERE x.block_hash=i.block_hash AND x.tx_index=i.tx_index AND error IS NOT NULL)) item
FROM canonical_transactions i JOIN blocks b ON b.hash=i.block_hash AND b.canonical
JOIN transactions t USING(tx_hash) JOIN receipts r USING(block_hash,tx_index);

CREATE VIEW explorer_tokens AS
SELECT s.contract,s.standard,t.name,t.symbol,jsonb_build_object('address_hash',cl_hex(s.contract),'type',s.standard,
 'name',t.name,'symbol',t.symbol,'decimals',t.decimals::text,'total_supply',t.total_supply::text,
 'exchange_rate',null,'icon_url',null,'circulating_market_cap',null,'volume_24h',null,
 'holders_count',(SELECT count(DISTINCT address)::text FROM current_balances WHERE contract=s.contract AND value>0)) item
FROM (SELECT DISTINCT ON (contract) contract,standard FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash
 WHERE b.canonical ORDER BY contract,b.height DESC,tx_index DESC,log_index DESC) s LEFT JOIN tokens t USING(contract);

CREATE VIEW explorer_transfers AS
SELECT x.*,b.height,b.timestamp,i.tx_hash,jsonb_build_object(
 'block_hash',cl_hex(b.hash),'block_number',b.height,'timestamp',b.timestamp,'transaction_hash',cl_hex(i.tx_hash),
 'log_index',x.log_index,'from',cl_address(sender),'to',cl_address(recipient),'token',t.item,
 'type',CASE WHEN sender=decode(repeat('00',20),'hex') THEN 'token_minting'
 WHEN recipient=decode(repeat('00',20),'hex') THEN 'token_burning' ELSE 'token_transfer' END,
 'total',jsonb_build_object('value',amount::text,'token_id',token_id::text,'decimals',t.item->'decimals'),
 'method',null) item
FROM token_transfers x JOIN blocks b ON b.hash=x.block_hash AND b.canonical
JOIN canonical_transactions i USING(block_hash,tx_index) JOIN explorer_tokens t USING(contract);

CREATE VIEW explorer_internal AS
SELECT x.*,b.height,i.tx_hash,jsonb_build_object('block_number',b.height,'timestamp',b.timestamp,
 'transaction_hash',cl_hex(i.tx_hash),'transaction_index',tx_index,'index',trace_index,'type',lower(kind),
 'from',cl_address(from_address),'to',cl_address(to_address),'value',value::text,'gas_used',x.gas_used::text,
 'success',error IS NULL,'error',error,'input',cl_hex(input),'output',cl_hex(output),'trace_address',trace_path) item
FROM internal_transactions x JOIN blocks b ON b.hash=x.block_hash AND b.canonical JOIN canonical_transactions i USING(block_hash,tx_index);

CREATE VIEW explorer_logs AS
SELECT l.*,i.tx_hash,b.height,jsonb_build_object('address',cl_address(emitter),'block_number',b.height,
 'block_hash',cl_hex(b.hash),'transaction_hash',cl_hex(i.tx_hash),'index',log_index,'data',cl_hex(data),
 'topics',ARRAY[cl_hex(topic0),cl_hex(topic1),cl_hex(topic2),cl_hex(topic3)],'decoded',null) item
FROM logs l JOIN blocks b ON b.hash=l.block_hash AND b.canonical JOIN canonical_transactions i USING(block_hash,tx_index);

CREATE VIEW explorer_withdrawals AS
SELECT w.*,b.height,jsonb_build_object('index',withdrawal_index,'validator_index',validator_index,
 'amount',amount_wei::text,'receiver',cl_address(w.address),
 'block_number',height,'timestamp',timestamp) item
FROM withdrawals w JOIN blocks b ON b.hash=w.block_hash AND b.canonical;
CREATE INDEX withdrawals_height_lookup ON withdrawals(block_hash);
CREATE INDEX blocks_miner ON blocks(miner,height DESC) WHERE canonical;
