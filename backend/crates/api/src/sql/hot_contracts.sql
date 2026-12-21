WITH recent AS (
 SELECT t.to_address AS contract_addr,
  count(*) AS transactions_count,
  coalesce(sum(r.gas_used),0) AS gas_used
 FROM blocks b
 JOIN canonical_transactions c ON c.block_hash=b.hash
 JOIN transactions t USING(tx_hash)
 JOIN receipts r USING(block_hash,tx_index)
 WHERE b.canonical AND EXISTS(SELECT FROM current_contract_codes code WHERE code.address=t.to_address) AND b.timestamp>=now()-$1::interval
 GROUP BY t.to_address
)
SELECT jsonb_build_object(
 'contract_address',cl_address(r.contract_addr),
 'balance',coalesce(bal.value::text,'0'),
 'transactions_count',r.transactions_count::text,
 'total_gas_used',r.gas_used::text)
FROM recent r
LEFT JOIN address_current_balances bal ON bal.address=r.contract_addr
WHERE ($2::numeric IS NULL
 OR (CASE WHEN $4='total_gas_used' THEN r.gas_used ELSE r.transactions_count END) < $2::numeric
 OR ((CASE WHEN $4='total_gas_used' THEN r.gas_used ELSE r.transactions_count END) = $2::numeric AND r.contract_addr > $3::bytea))
ORDER BY CASE WHEN $4='total_gas_used' THEN r.gas_used ELSE r.transactions_count END DESC, r.contract_addr ASC
LIMIT $5 OFFSET $6