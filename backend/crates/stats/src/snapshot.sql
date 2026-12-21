WITH recent AS (SELECT height,timestamp FROM blocks WHERE canonical ORDER BY height DESC LIMIT 101),
 fees AS (
  SELECT fee, tx_n AS n, fee_n FROM chain_fees_24h()
 )
SELECT jsonb_build_object(
 'total_blocks',coalesce((SELECT sum(blocks) FROM canonical_days),0)::text,
 'total_transactions',coalesce((SELECT sum(transactions) FROM canonical_days),0)::text,
 'total_addresses',coalesce((SELECT sum(total) FROM explorer_counts WHERE kind='address'),0)::text,
 'average_block_time',(SELECT coalesce(extract(epoch FROM (max(timestamp)-min(timestamp)))/nullif(max(height)-min(height),0),0)::text FROM recent),
 'transactions_today',coalesce((SELECT transactions FROM canonical_days WHERE day=(now() AT TIME ZONE 'UTC')::date),0)::text,
 'yesterday_transactions',coalesce((SELECT transactions FROM canonical_days WHERE day=(now() AT TIME ZONE 'UTC')::date-1),0)::text,
 'pending',(SELECT count(*)::text FROM pending_payload CROSS JOIN LATERAL jsonb_array_elements(items) WHERE observed_at>now()-interval '30 seconds'),
 'fees_24h',(SELECT fee::text FROM fees),
 'avg_fee_24h',(SELECT CASE WHEN fee_n=0 THEN '0' ELSE (fee/fee_n)::text END FROM fees),
 'contracts',(SELECT count(*)::text FROM current_contract_codes),
 'verified',(SELECT count(*)::text FROM current_verifications),
 'new_contracts_24h',(SELECT count(*)::text FROM current_contract_codes c JOIN blocks b ON b.hash=c.block_hash WHERE b.timestamp>now()-interval '24 hours'),
 'new_verified_24h',(SELECT count(*)::text FROM current_verifications WHERE verified_at>now()-interval '24 hours')
)
FROM chain_state;
