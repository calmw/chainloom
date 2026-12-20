SELECT jsonb_build_object(
 'transactions_count',coalesce(s.transactions_count,0),
 'gas_usage_count',coalesce(s.gas_usage_count,0),
 'token_transfers_count',coalesce(s.token_transfers_count,0),
 'token_balances_count',coalesce(s.token_balances_count,0),
 'internal_transactions_count',coalesce(s.internal_transactions_count,0),
 'logs_count',coalesce(s.logs_count,0),
 'withdrawals_count',coalesce(s.withdrawals_count,0),
 'validations_count',coalesce(s.validations_count,0))
FROM (SELECT $1::bytea AS address) a
LEFT JOIN address_statistics s ON s.address=a.address
