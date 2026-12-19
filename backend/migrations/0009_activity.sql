ALTER TABLE token_transfers ADD COLUMN standard text CHECK(standard IN ('ERC-20','ERC-721','ERC-1155'));
CREATE INDEX transfers_by_asset ON token_transfers(contract,token_id,block_hash);
CREATE INDEX internal_sender ON internal_transactions(from_address,block_hash);
CREATE INDEX internal_recipient ON internal_transactions(to_address,block_hash);
