-- Dedicated database. Login roles must already exist. Reapply after migrations.
GRANT USAGE ON SCHEMA public TO chainloom_api, chainloom_indexer, chainloom_worker, chainloom_stats, chainloom_verifier;
GRANT SELECT ON blocks,chain_state,missing_ranges,coverage,addresses,transactions,
 tx_inclusions,canonical_transactions,receipts,logs,address_txs,current_contract_codes,
 current_verifications,internal_transactions,tokens,token_instances,token_transfers,
 current_balances,withdrawals TO chainloom_api;
GRANT SELECT,INSERT,UPDATE,DELETE ON blocks,chain_state,coverage,missing_ranges,
 addresses,transactions,tx_inclusions,canonical_transactions,receipts,logs,address_txs,jobs
 TO chainloom_indexer;
GRANT USAGE ON SEQUENCE jobs_id_seq TO chainloom_indexer;
GRANT SELECT ON chain_state,blocks,jobs,contract_codes TO chainloom_worker;
GRANT UPDATE ON jobs TO chainloom_worker;
GRANT INSERT ON contract_codes,addresses,token_registry,token_snapshots,balance_snapshots TO chainloom_worker;
GRANT USAGE ON SEQUENCE balance_snapshots_id_seq TO chainloom_worker;
GRANT SELECT ON blocks,chain_state,missing_ranges TO chainloom_stats;
GRANT SELECT ON current_contract_codes,current_verifications TO chainloom_verifier;
GRANT INSERT ON contract_verifications TO chainloom_verifier;
REVOKE EXECUTE ON FUNCTION publish_height(bigint,bytea,bytea), rewind_chain(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION publish_height(bigint,bytea,bytea), rewind_chain(bigint) TO chainloom_indexer;
GRANT SELECT,INSERT ON token_transfers,token_registry,instance_snapshots TO chainloom_indexer;
GRANT SELECT ON tx_inclusions TO chainloom_worker;
GRANT INSERT ON internal_transactions TO chainloom_worker;
GRANT SELECT(kind,state,block_hash) ON jobs TO chainloom_api;
GRANT SELECT(address,block_hash,code_hash) ON contract_codes TO chainloom_api;
GRANT SELECT(address,code_hash,abi) ON contract_verifications TO chainloom_api;
