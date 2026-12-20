SELECT cl_address($1)||jsonb_build_object('coin_balance',c.value::text,'block_number_balance_updated_at',c.height,
 'creator_address_hash',cl_hex(x.from_address),'creation_transaction_hash',cl_hex(x.tx_hash),
 'creation_status',CASE WHEN x.tx_hash IS NOT NULL THEN 'success' END,
 'token',(SELECT item FROM explorer_tokens WHERE contract=$1),'exchange_rate',(SELECT coin_price::text FROM market_quotes),
 'has_logs',EXISTS(SELECT FROM explorer_logs WHERE emitter=$1),
 'has_token_transfers',EXISTS(SELECT FROM explorer_transfers WHERE sender=$1 OR recipient=$1),
 'has_tokens',EXISTS(SELECT FROM current_balances WHERE address=$1 AND contract IS NOT NULL AND value>0),
 'has_validated_blocks',EXISTS(SELECT FROM blocks WHERE canonical AND miner=$1),
 'has_withdrawals',EXISTS(SELECT FROM explorer_withdrawals WHERE address=$1))
 FROM (SELECT 1) seed LEFT JOIN current_balances c ON c.address=$1 AND c.contract IS NULL
 LEFT JOIN LATERAL (SELECT from_address,tx_hash FROM explorer_txs WHERE contract_address=$1 ORDER BY height DESC LIMIT 1) x ON true
