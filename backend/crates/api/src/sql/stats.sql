WITH recent AS (SELECT * FROM blocks WHERE canonical ORDER BY height DESC LIMIT 101)
SELECT jsonb_build_object('total_blocks',coalesce(sum(blocks),0)::text,
 'total_transactions',coalesce(sum(transactions),0)::text,
 'total_addresses',(SELECT sum(total)::text FROM explorer_counts WHERE kind='address'),
 'average_block_time',(SELECT coalesce(1000*extract(epoch FROM (max(timestamp)-min(timestamp)))/nullif(max(height)-min(height),0),0) FROM recent),
 'transactions_today',coalesce(sum(transactions) FILTER(WHERE day=(now() AT TIME ZONE 'UTC')::date),0)::text,
 'gas_used_today',coalesce(sum(gas_used) FILTER(WHERE day=(now() AT TIME ZONE 'UTC')::date),0)::text,
 'network_utilization_percentage',(SELECT coalesce(100*sum(gas_used)/nullif(sum(gas_limit),0),0) FROM recent),
 'coin_price',(SELECT closing_price::text FROM native_market_history WHERE day BETWEEN current_date-1 AND current_date ORDER BY day DESC LIMIT 1),'coin_price_change_percentage',null,'gas_prices',null,'gas_prices_update_in',30000,
 'market_cap',(SELECT market_cap::text FROM native_market_history WHERE day BETWEEN current_date-1 AND current_date ORDER BY day DESC LIMIT 1),'tvl',null,'coin_image',null,'secondary_coin_price',null,'static_gas_price',null)
FROM canonical_days
