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
GRANT SELECT ON balance_snapshots,blocks TO chainloom_worker;
GRANT USAGE ON SEQUENCE balance_snapshots_id_seq TO chainloom_worker;
GRANT SELECT ON blocks,chain_state,missing_ranges TO chainloom_stats;
GRANT SELECT ON current_contract_codes,current_verifications TO chainloom_verifier,chainloom_stats;
GRANT INSERT ON contract_verifications TO chainloom_verifier;
REVOKE EXECUTE ON FUNCTION publish_height(bigint,bytea,bytea), rewind_chain(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION publish_height(bigint,bytea,bytea), rewind_chain(bigint) TO chainloom_indexer;
GRANT SELECT,INSERT ON token_transfers,token_registry,instance_snapshots TO chainloom_indexer;
GRANT SELECT ON explorer_transfers,explorer_internal,explorer_logs,explorer_withdrawals,
 explorer_instances,tokens,token_instances,current_balances TO chainloom_indexer;
GRANT SELECT ON tx_inclusions TO chainloom_worker;
GRANT INSERT ON internal_transactions TO chainloom_worker;
GRANT SELECT(kind,state,block_hash,retry_at,lease_until) ON jobs TO chainloom_api;
GRANT SELECT(address,block_hash,code_hash) ON contract_codes TO chainloom_api;
GRANT SELECT(address,code_hash,abi) ON contract_verifications TO chainloom_api;
 GRANT SELECT ON explorer_blocks,explorer_txs,explorer_tokens,explorer_transfers,explorer_internal,explorer_logs,explorer_withdrawals TO chainloom_api;
GRANT SELECT ON token_registry TO chainloom_api;
GRANT SELECT,INSERT ON withdrawals TO chainloom_indexer;
GRANT SELECT ON balance_snapshots TO chainloom_api;
GRANT SELECT,INSERT,UPDATE ON pending_payload TO chainloom_indexer;
GRANT SELECT ON explorer_pending,explorer_uncles,explorer_instances TO chainloom_api;
GRANT INSERT ON uncle_headers,nft_documents TO chainloom_worker;
GRANT EXECUTE ON FUNCTION cl_account(bytea,text,text,bigint,jsonb) TO chainloom_api;
GRANT EXECUTE ON FUNCTION cl_login(text,text,jsonb), cl_refetch_nft(bytea,numeric), cl_link(bytea,text,jsonb) TO chainloom_api;
GRANT SELECT ON receipts,transactions,canonical_transactions,current_contract_codes,current_verifications,pending_payload,addresses,address_txs,tx_inclusions TO chainloom_stats;
GRANT EXECUTE ON FUNCTION block_reward_parts(bytea) TO chainloom_stats;
GRANT SELECT ON explorer_operations,call_traces,native_market_history,beacon_deposit_logs,entry_points TO chainloom_api;
GRANT SELECT ON native_market_history TO chainloom_worker;
GRANT INSERT ON call_traces TO chainloom_worker;
GRANT SELECT(block_hash) ON call_traces TO chainloom_indexer;
GRANT SELECT ON canonical_days,stats_daily,explorer_counts TO chainloom_api,chainloom_stats;
GRANT EXECUTE ON FUNCTION chain_fees_24h() TO chainloom_api,chainloom_stats;
GRANT SELECT(observed_at) ON pending_payload TO chainloom_api;
GRANT EXECUTE ON FUNCTION record_quote(bigint,float8,float8) TO chainloom_worker;
GRANT EXECUTE ON FUNCTION record_market(bigint,float8,float8,numeric,numeric,numeric,text,numeric,text,boolean) TO chainloom_worker;
GRANT EXECUTE ON FUNCTION record_live_coin(numeric,numeric,numeric,numeric,numeric,text,numeric,text,boolean) TO chainloom_worker;
GRANT EXECUTE ON FUNCTION record_history_day(date,numeric,numeric,numeric,numeric,boolean) TO chainloom_worker;
GRANT EXECUTE ON FUNCTION record_token_market(bytea,numeric,numeric,numeric,numeric,text,text) TO chainloom_worker;
GRANT SELECT ON market_quotes,beacon_deposit_status,chain_reward_config,uncle_headers,token_market TO chainloom_api;
GRANT SELECT,INSERT,UPDATE ON token_market TO chainloom_worker;
GRANT SELECT ON token_registry,tokens TO chainloom_worker;
GRANT SELECT,INSERT,UPDATE ON native_market_history TO chainloom_worker;
GRANT EXECUTE ON FUNCTION block_reward_parts(bytea), block_static_reward(bigint), cl_public_tags(bytea), receipt_blob_fee(jsonb) TO chainloom_api;
GRANT SELECT ON transactions,canonical_transactions,receipts,logs,blocks,beacon_deposit_logs TO chainloom_worker;
GRANT SELECT,INSERT,UPDATE ON blob_bodies,beacon_deposit_status,chain_reward_config,market_quotes TO chainloom_worker;
GRANT SELECT,INSERT,UPDATE ON secondary_market_history TO chainloom_worker;
GRANT INSERT ON nft_images TO chainloom_worker;
GRANT SELECT ON nft_images,current_nft_documents TO chainloom_api;
GRANT SELECT ON address_current_balances,token_current_balances,nft_current_owners,
 token_holder_counts,address_statistics,chain_events TO chainloom_api,chainloom_stats;
GRANT UPDATE(published_at) ON chain_events TO chainloom_api;
GRANT SELECT,INSERT,UPDATE,DELETE ON address_current_balances,token_current_balances,
 nft_current_owners,token_holder_counts,address_statistics TO chainloom_indexer,chainloom_worker;
GRANT SELECT,INSERT ON chain_events TO chainloom_indexer,chainloom_worker;
GRANT USAGE ON SEQUENCE chain_events_id_seq TO chainloom_indexer,chainloom_worker;
GRANT SELECT, INSERT, UPDATE ON positive_slots TO chainloom_worker,chainloom_indexer;
GRANT SELECT ON internal_transactions TO chainloom_indexer;
GRANT SELECT ON balance_snapshots TO chainloom_indexer;
GRANT SELECT ON secondary_market_history TO chainloom_api;
GRANT SELECT ON state_changes,state_change_blocks TO chainloom_api;
GRANT EXECUTE ON FUNCTION project_changes(bytea,jsonb) TO chainloom_indexer,chainloom_worker;
GRANT EXECUTE ON FUNCTION contract_creation_input(bytea), solidity_constructor_args(bytea) TO chainloom_api;
GRANT SELECT ON explorer_tokens,explorer_transfers,explorer_instances TO chainloom_api,chainloom_indexer;
GRANT SELECT,INSERT,UPDATE,DELETE ON imported_token_info,audit_reports,scam_badges,blob_bodies TO chainloom_api;
GRANT USAGE,SELECT ON SEQUENCE audit_reports_id_seq TO chainloom_api;
GRANT EXECUTE ON FUNCTION finish_changes(bytea,jsonb) TO chainloom_worker;
GRANT SELECT ON state_change_blocks TO chainloom_indexer;
GRANT SELECT ON state_versions TO chainloom_api;
GRANT EXECUTE ON FUNCTION request_balances(bytea,integer,jsonb) TO chainloom_api;
GRANT EXECUTE ON FUNCTION csv_store(text),csv_read(uuid,boolean),csv_usage() TO chainloom_api;
