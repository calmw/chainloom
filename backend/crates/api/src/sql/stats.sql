WITH recent AS (SELECT * FROM blocks WHERE canonical ORDER BY height DESC LIMIT 101)
SELECT jsonb_build_object('total_blocks',coalesce(sum(blocks),0)::text,
 'total_transactions',coalesce(sum(transactions),0)::text,
 'total_addresses',(SELECT sum(total)::text FROM explorer_counts WHERE kind='address'),
 'average_block_time',(SELECT coalesce(1000*extract(epoch FROM (max(timestamp)-min(timestamp)))/nullif(max(height)-min(height),0),0) FROM recent),
 'transactions_today',coalesce(sum(transactions) FILTER(WHERE day=(now() AT TIME ZONE 'UTC')::date),0)::text,
 'gas_used_today',coalesce(sum(gas_used) FILTER(WHERE day=(now() AT TIME ZONE 'UTC')::date),0)::text,
 'network_utilization_percentage',(SELECT coalesce(100*sum(gas_used)/nullif(sum(gas_limit),0),0) FROM recent),
 'coin_price',coalesce((SELECT coin_price::text FROM market_quotes),(SELECT closing_price::text FROM native_market_history WHERE day BETWEEN (now() AT TIME ZONE 'UTC')::date-1 AND (now() AT TIME ZONE 'UTC')::date ORDER BY day DESC LIMIT 1)),
 'coin_price_change_percentage',(
  SELECT CASE WHEN live.price IS NULL OR yesterday.closing_price IS NULL OR yesterday.closing_price=0 THEN NULL
   ELSE ceil(((live.price/yesterday.closing_price)-1)*10000)/100 END
  FROM (SELECT coalesce((SELECT coin_price FROM market_quotes),(SELECT closing_price FROM native_market_history WHERE day BETWEEN (now() AT TIME ZONE 'UTC')::date-1 AND (now() AT TIME ZONE 'UTC')::date ORDER BY day DESC LIMIT 1)) price) live
  LEFT JOIN (SELECT closing_price FROM native_market_history WHERE day < (now() AT TIME ZONE 'UTC')::date ORDER BY day DESC LIMIT 1) yesterday ON true
 ),
 'gas_prices',null,'gas_prices_update_in',30000,
 'market_cap',coalesce((SELECT market_cap::text FROM market_quotes),(SELECT market_cap::text FROM native_market_history WHERE day BETWEEN (now() AT TIME ZONE 'UTC')::date-1 AND (now() AT TIME ZONE 'UTC')::date ORDER BY day DESC LIMIT 1)),
 'tvl',(SELECT tvl::text FROM market_quotes),
 'coin_image',(SELECT coin_image FROM market_quotes),
 'secondary_coin_price',coalesce((SELECT secondary_coin_price::text FROM market_quotes),(SELECT closing_price::text FROM secondary_market_history ORDER BY day DESC LIMIT 1)),
 'secondary_coin_image',(SELECT secondary_coin_image FROM market_quotes),
 'static_gas_price',nullif(current_setting('chainloom.static_gas_price', true),''))
FROM canonical_days
