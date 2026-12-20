WITH recent AS (
 SELECT t.to_address AS address,count(*) AS transactions_count,
  coalesce(sum(r.gas_used),0) AS gas_used,max(b.timestamp) AS last_seen
 FROM blocks b
 JOIN canonical_transactions c ON c.block_hash=b.hash
 JOIN transactions t USING(tx_hash)
 JOIN receipts r USING(block_hash,tx_index)
 WHERE b.canonical AND EXISTS(SELECT FROM current_contract_codes code WHERE code.address=t.to_address) AND b.timestamp>=now()-$1::interval
 GROUP BY t.to_address
)
SELECT jsonb_build_object(
 'address',cl_address(address),'transactions_count',transactions_count::text,
 'total_gas_used',gas_used::text,'last_seen',last_seen)
FROM recent
WHERE ($2::numeric IS NULL
 OR (CASE WHEN $4='total_gas_used' THEN gas_used ELSE transactions_count END) < $2::numeric
 OR ((CASE WHEN $4='total_gas_used' THEN gas_used ELSE transactions_count END) = $2::numeric AND address > $3::bytea))
ORDER BY CASE WHEN $4='total_gas_used' THEN gas_used ELSE transactions_count END DESC, address ASC
LIMIT $5 OFFSET $6
