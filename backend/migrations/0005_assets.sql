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
