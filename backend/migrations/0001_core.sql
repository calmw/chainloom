-- Merged: 0001_sync.sql 0002_metadata.sql 0003_transactions.sql 0004_jobs.sql 0005_assets.sql 0006_extensions.sql

-- >>> 0001_sync.sql
CREATE TABLE chain_state (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    chain_id numeric(20,0) NOT NULL CHECK (chain_id >= 0),
    genesis_hash bytea NOT NULL CHECK (octet_length(genesis_hash)=32),
    start_height bigint NOT NULL CHECK (start_height >= 0),
    epoch bigint NOT NULL DEFAULT 0,
    coverage_revision bigint NOT NULL DEFAULT 0
);

CREATE TABLE blocks (
    hash bytea PRIMARY KEY CHECK (octet_length(hash)=32),
    height bigint NOT NULL CHECK (height >= 0),
    parent_hash bytea NOT NULL CHECK (octet_length(parent_hash)=32),
    canonical boolean NOT NULL
);
CREATE UNIQUE INDEX canonical_height ON blocks(height) WHERE canonical;

CREATE TABLE coverage (
    lo bigint PRIMARY KEY CHECK (lo >= 0),
    hi bigint NOT NULL CHECK (hi >= lo),
    parent_hash bytea NOT NULL CHECK (octet_length(parent_hash)=32),
    tip_hash bytea NOT NULL REFERENCES blocks(hash),
    EXCLUDE USING gist (int8range(lo, hi, '[]') WITH &&)
);

CREATE TABLE missing_ranges (
    lo bigint PRIMARY KEY CHECK (lo >= 0),
    hi bigint NOT NULL CHECK (hi >= lo),
    priority smallint NOT NULL CHECK (priority BETWEEN 0 AND 3),
    epoch bigint NOT NULL,
    lease_token uuid,
    lease_until timestamptz,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    retry_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((lease_token IS NULL) = (lease_until IS NULL)),
    EXCLUDE USING gist (int8range(lo, hi, '[]') WITH &&)
);

-- >>> 0002_metadata.sql
CREATE DOMAIN evm_hash AS bytea CHECK (octet_length(VALUE)=32);
CREATE DOMAIN evm_address AS bytea CHECK (octet_length(VALUE)=20);
CREATE DOMAIN uint256 AS numeric(78,0) CHECK (VALUE>=0 AND VALUE<=115792089237316195423570985008687907853269984665640564039457584007913129639935);
ALTER TABLE chain_state
 ADD observed_height bigint, ADD observed_hash evm_hash,
 ADD live_height bigint, ADD live_hash bytea REFERENCES blocks(hash),
 ADD complete_through bigint, ADD updated_at timestamptz NOT NULL DEFAULT now(),
 ADD CHECK ((observed_height IS NULL)=(observed_hash IS NULL)),
 ADD CHECK ((live_height IS NULL)=(live_hash IS NULL));
ALTER TABLE blocks ADD UNIQUE(hash,height), ADD timestamp timestamptz, ADD miner evm_address,
 ADD gas_limit uint256, ADD gas_used uint256, ADD base_fee uint256,
 ADD size bigint, ADD tx_count integer CHECK(tx_count>=0),
 ADD state_root evm_hash, ADD receipts_root evm_hash, ADD transactions_root evm_hash,
 ADD extra_data bytea, ADD extra jsonb, ADD CHECK (gas_used<=gas_limit);
CREATE INDEX blocks_parent ON blocks(parent_hash);
ALTER TABLE missing_ranges ADD paused boolean NOT NULL DEFAULT false, ADD last_error text;
CREATE INDEX missing_priority ON missing_ranges(priority,hi DESC) WHERE lease_token IS NULL AND NOT paused;
CREATE INDEX missing_lease ON missing_ranges(lease_until) WHERE lease_token IS NOT NULL;
CREATE INDEX missing_age ON missing_ranges(created_at);

-- >>> 0003_transactions.sql
CREATE TABLE addresses(address evm_address PRIMARY KEY, inserted_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE transactions(
 tx_hash evm_hash PRIMARY KEY, from_address evm_address NOT NULL REFERENCES addresses,
 to_address evm_address REFERENCES addresses, nonce uint256 NOT NULL, value uint256 NOT NULL,
 gas_limit uint256 NOT NULL, kind integer NOT NULL, gas_price uint256, max_fee_per_gas uint256,
 max_priority_fee_per_gas uint256, input bytea NOT NULL, signature jsonb, extra jsonb NOT NULL
);
CREATE TABLE tx_inclusions(
 block_hash bytea REFERENCES blocks, tx_index integer CHECK(tx_index>=0), tx_hash evm_hash NOT NULL REFERENCES transactions,
 PRIMARY KEY(block_hash,tx_index), UNIQUE(block_hash,tx_hash), UNIQUE(block_hash,tx_index,tx_hash)
);
CREATE INDEX inclusions_hash ON tx_inclusions(tx_hash);
CREATE TABLE canonical_transactions(
 tx_hash evm_hash PRIMARY KEY, block_hash bytea NOT NULL, tx_index integer NOT NULL,
 FOREIGN KEY(block_hash,tx_index,tx_hash) REFERENCES tx_inclusions(block_hash,tx_index,tx_hash)
);
CREATE INDEX canonical_position ON canonical_transactions(block_hash,tx_index);
CREATE TABLE receipts(
 block_hash bytea, tx_index integer, status smallint CHECK(status IN (0,1)), post_state evm_hash,
 gas_used uint256 NOT NULL,cumulative_gas_used uint256 NOT NULL,effective_gas_price uint256,
 contract_address evm_address REFERENCES addresses, logs_bloom bytea NOT NULL CHECK(octet_length(logs_bloom)=256),
 extra jsonb NOT NULL, PRIMARY KEY(block_hash,tx_index),
 FOREIGN KEY(block_hash,tx_index) REFERENCES tx_inclusions, CHECK((status IS NULL)<>(post_state IS NULL))
);
CREATE TABLE logs(
 block_hash bytea, tx_index integer,log_index integer CHECK(log_index>=0),emitter evm_address NOT NULL,
 topic0 evm_hash,topic1 evm_hash,topic2 evm_hash,topic3 evm_hash,data bytea NOT NULL,
 PRIMARY KEY(block_hash,tx_index,log_index), FOREIGN KEY(block_hash,tx_index) REFERENCES receipts
);
CREATE TABLE address_txs(
 address evm_address REFERENCES addresses,block_hash bytea,tx_index integer,height bigint NOT NULL,
 roles smallint NOT NULL CHECK(roles BETWEEN 1 AND 7), PRIMARY KEY(address,block_hash,tx_index),
 FOREIGN KEY(block_hash,tx_index) REFERENCES tx_inclusions,
 FOREIGN KEY(block_hash,height) REFERENCES blocks(hash,height)
);
CREATE INDEX address_history ON address_txs(address,height DESC,tx_index DESC) INCLUDE(block_hash,roles);
CREATE INDEX address_position ON address_txs(block_hash,tx_index);

-- >>> 0004_jobs.sql
CREATE TABLE jobs(
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,kind text NOT NULL,block_hash bytea NOT NULL REFERENCES blocks,
 object_key bytea NOT NULL,handler_version integer NOT NULL DEFAULT 1,epoch bigint NOT NULL,
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','leased','done','cancelled','dead')),
 attempts integer NOT NULL DEFAULT 0,retry_at timestamptz NOT NULL DEFAULT now(),lease_token uuid,
 lease_until timestamptz,last_error text, UNIQUE(kind,block_hash,object_key,handler_version),
 CHECK ((state='leased')=(lease_token IS NOT NULL) AND (lease_until IS NULL)=(lease_token IS NULL))
);
CREATE INDEX jobs_due ON jobs(kind,retry_at,id) WHERE state='queued';
CREATE INDEX jobs_expiry ON jobs(lease_until) WHERE state='leased';
CREATE INDEX jobs_block ON jobs(block_hash);

-- >>> 0005_assets.sql
CREATE TABLE tokens(contract evm_address PRIMARY KEY REFERENCES addresses,standard text NOT NULL,
 name text,symbol text,decimals smallint CHECK(decimals BETWEEN 0 AND 255),total_supply uint256,
 source_block bytea NOT NULL REFERENCES blocks,updated_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE token_transfers(
 block_hash bytea,tx_index integer,log_index integer,batch_index integer CHECK(batch_index>=0),
 contract evm_address NOT NULL REFERENCES tokens,sender evm_address NOT NULL REFERENCES addresses,
 recipient evm_address NOT NULL REFERENCES addresses,token_id uint256,amount uint256 NOT NULL,
 PRIMARY KEY(block_hash,tx_index,log_index,batch_index),FOREIGN KEY(block_hash,tx_index,log_index) REFERENCES logs
);
CREATE INDEX token_history ON token_transfers(contract,block_hash);
CREATE INDEX sender_history ON token_transfers(sender,block_hash);
CREATE INDEX recipient_history ON token_transfers(recipient,block_hash);
CREATE TABLE token_instances(contract evm_address REFERENCES tokens,token_id uint256,metadata_uri text,
 metadata jsonb,owner evm_address REFERENCES addresses,source_block bytea NOT NULL REFERENCES blocks,
 tx_index integer NOT NULL,log_index integer NOT NULL,batch_index integer NOT NULL,PRIMARY KEY(contract,token_id));
CREATE INDEX nft_owner ON token_instances(owner,contract,token_id) WHERE owner IS NOT NULL;
CREATE TABLE balance_snapshots(
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,address evm_address NOT NULL REFERENCES addresses,
 contract evm_address REFERENCES tokens,token_id uint256,block_hash bytea NOT NULL,height bigint NOT NULL,
 value uint256 NOT NULL,fetched_at timestamptz NOT NULL DEFAULT now(),CHECK(token_id IS NULL OR contract IS NOT NULL),
 FOREIGN KEY(block_hash,height) REFERENCES blocks(hash,height),
 UNIQUE NULLS NOT DISTINCT(address,contract,token_id,block_hash)
);
CREATE INDEX balance_history ON balance_snapshots(address,contract,token_id,height DESC);
CREATE INDEX balance_block ON balance_snapshots(block_hash);
-- A view avoids stale pointers after a fork. Materialize only after measuring query load.
CREATE VIEW current_balances AS
 SELECT DISTINCT ON(s.address,s.contract,s.token_id) s.* FROM balance_snapshots s
 JOIN blocks b ON b.hash=s.block_hash AND b.canonical
 ORDER BY s.address,s.contract,s.token_id,s.height DESC;

-- >>> 0006_extensions.sql
CREATE TABLE internal_transactions(
 block_hash bytea,tx_index integer,trace_index integer,trace_path integer[] NOT NULL,kind text NOT NULL,
 from_address evm_address,to_address evm_address,value uint256 NOT NULL,gas_used uint256,input bytea,output bytea,error text,
 PRIMARY KEY(block_hash,tx_index,trace_index),FOREIGN KEY(block_hash,tx_index) REFERENCES tx_inclusions
);
CREATE TABLE withdrawals(block_hash bytea REFERENCES blocks,withdrawal_index bigint CHECK(withdrawal_index>=0),
 validator_index bigint NOT NULL CHECK(validator_index>=0),address evm_address NOT NULL REFERENCES addresses,
 amount_wei uint256 NOT NULL,PRIMARY KEY(block_hash,withdrawal_index));
CREATE INDEX withdrawal_history ON withdrawals(address,withdrawal_index DESC);
CREATE TABLE contract_codes(address evm_address REFERENCES addresses,block_hash bytea REFERENCES blocks,
 code_hash evm_hash NOT NULL,runtime_code bytea NOT NULL,PRIMARY KEY(address,block_hash));
CREATE INDEX code_lookup ON contract_codes(address,code_hash);
CREATE TABLE contract_verifications(address evm_address REFERENCES addresses,code_hash evm_hash,
 compiler text NOT NULL,language text NOT NULL,settings jsonb NOT NULL,sources jsonb NOT NULL,
 abi jsonb NOT NULL,verified_at timestamptz NOT NULL DEFAULT now(),provider text NOT NULL,
 PRIMARY KEY(address,code_hash));
