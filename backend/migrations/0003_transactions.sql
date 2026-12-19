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
