WITH holders AS (
 SELECT address,value,token_id FROM current_balances
 WHERE contract=$1 AND value>0 AND ($2::text IS NULL OR token_id=$2::numeric)
 UNION ALL
 SELECT owner,1,token_id FROM token_instances
 WHERE contract=$1 AND owner IS NOT NULL AND $2::text IS NOT NULL AND token_id=$2::numeric
)
SELECT jsonb_build_object('address',cl_address(address),'value',value::text,'token_id',token_id::text,'is_burn_address',false)
FROM holders
WHERE ($3::numeric IS NULL
 OR value < $3::numeric
 OR (value = $3::numeric AND address > $4::bytea)
 OR (value = $3::numeric AND address = $4::bytea AND coalesce(token_id,-1) > coalesce($7::numeric,-1)))
ORDER BY value DESC, address ASC, token_id ASC NULLS FIRST
LIMIT $5 OFFSET $6
