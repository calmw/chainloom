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
