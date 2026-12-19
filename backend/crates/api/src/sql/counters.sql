SELECT jsonb_build_object(
 'transactions_count',(SELECT count(*) FROM address_txs a JOIN blocks b ON b.hash=a.block_hash WHERE b.canonical AND address=$1),
 'gas_usage_count',(SELECT coalesce(sum(r.gas_used),0) FROM receipts r JOIN canonical_transactions i USING(block_hash,tx_index) JOIN transactions t USING(tx_hash) WHERE t.from_address=$1),
 'token_transfers_count',(SELECT count(*) FROM explorer_transfers WHERE sender=$1 OR recipient=$1),
 'token_balances_count',(SELECT count(*) FROM current_balances WHERE address=$1 AND contract IS NOT NULL AND value>0),
 'internal_transactions_count',(SELECT count(*) FROM explorer_internal WHERE from_address=$1 OR to_address=$1),
 'logs_count',(SELECT count(*) FROM explorer_logs WHERE emitter=$1),
 'withdrawals_count',(SELECT count(*) FROM explorer_withdrawals WHERE address=$1),
 'validations_count',(SELECT count(*) FROM blocks WHERE canonical AND miner=$1))
