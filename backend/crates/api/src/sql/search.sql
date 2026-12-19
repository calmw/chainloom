SELECT item FROM (
 SELECT 1 rank,jsonb_build_object('type','block','block_hash',cl_hex(hash),'block_number',height,'block_type','block','timestamp',timestamp) item
 FROM blocks WHERE canonical AND (height=$2 OR hash=$1)
 UNION ALL SELECT 2,jsonb_build_object('type','transaction','transaction_hash',cl_hex(tx_hash),'timestamp',timestamp) FROM explorer_txs WHERE tx_hash=$1
 UNION ALL SELECT 3,jsonb_build_object('type','token','address_hash',cl_hex(contract),'token_type',standard,'name',name,'symbol',symbol,
 'is_smart_contract_verified',EXISTS(SELECT FROM current_verifications WHERE address=contract))
 FROM explorer_tokens WHERE contract=$1 OR strpos(lower(name),lower($3))>0 OR strpos(lower(symbol),lower($3))>0
 UNION ALL SELECT 4,cl_address(address)||jsonb_build_object('type','address','address_hash',cl_hex(address)) FROM addresses WHERE address=$1
) s ORDER BY rank,item->>'address_hash' LIMIT 50
