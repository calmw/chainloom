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
