WITH recent AS (SELECT * FROM blocks WHERE canonical ORDER BY height DESC LIMIT 101)
SELECT jsonb_build_object('total_blocks',(SELECT count(*)::text FROM blocks WHERE canonical),
 'total_transactions',(SELECT count(*)::text FROM canonical_transactions),
 'total_addresses',(SELECT count(*)::text FROM addresses),
 'average_block_time',coalesce(1000*extract(epoch FROM (max(timestamp)-min(timestamp)))/nullif(max(height)-min(height),0),0),
 'transactions_today',(SELECT coalesce(sum(tx_count),0)::text FROM blocks WHERE canonical AND timestamp>=date_trunc('day',now(),'UTC')),
 'gas_used_today',(SELECT coalesce(sum(gas_used),0)::text FROM blocks WHERE canonical AND timestamp>=date_trunc('day',now(),'UTC')),
 'network_utilization_percentage',coalesce(100*sum(gas_used)/nullif(sum(gas_limit),0),0),
 'coin_price',(SELECT closing_price::text FROM native_market_history WHERE day BETWEEN current_date-1 AND current_date ORDER BY day DESC LIMIT 1),'coin_price_change_percentage',null,'gas_prices',null,'gas_prices_update_in',30000,
 'market_cap',(SELECT market_cap::text FROM native_market_history WHERE day BETWEEN current_date-1 AND current_date ORDER BY day DESC LIMIT 1),'tvl',null,'coin_image',null,'secondary_coin_price',null,'static_gas_price',null)
FROM recent
