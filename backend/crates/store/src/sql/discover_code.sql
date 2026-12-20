SELECT discover_code(a,$1,false) FROM (
 SELECT t.to_address a FROM tx_inclusions i JOIN transactions t USING(tx_hash) WHERE i.block_hash=$1
 UNION SELECT emitter FROM logs WHERE block_hash=$1
) targets WHERE a IS NOT NULL ORDER BY a
