WITH target AS (
 SELECT c.*,b.height,t.to_address,t.input FROM canonical_transactions c
 JOIN blocks b ON b.hash=c.block_hash AND b.canonical JOIN transactions t USING(tx_hash)
 WHERE tx_hash=$1
), events AS (
 SELECT l.* FROM logs l JOIN target USING(block_hash,tx_index)
), calls AS (
 SELECT i.* FROM internal_transactions i JOIN target USING(block_hash,tx_index)
), contracts AS (
 SELECT to_address a FROM target UNION SELECT emitter FROM events UNION SELECT to_address FROM calls
), known AS (
 SELECT '0x'||encode(a,'hex') address,v.abi FROM contracts CROSS JOIN target t
 CROSS JOIN LATERAL (
 SELECT code_hash FROM contract_codes cc JOIN blocks b ON b.hash=cc.block_hash
 WHERE cc.address=a AND b.canonical AND b.height<=t.height ORDER BY b.height DESC LIMIT 1
 ) code JOIN contract_verifications v ON v.address=a AND v.code_hash=code.code_hash
)
SELECT jsonb_build_object('height',height,'block_hash','0x'||encode(block_hash,'hex'),
 'tx_hash','0x'||encode(tx_hash,'hex'),'to','0x'||encode(to_address,'hex'),'input','0x'||encode(input,'hex'),
 'abis',(SELECT jsonb_object_agg(address,abi) FROM known),
 'trace_status',coalesce((SELECT state FROM jobs j WHERE j.kind='trace' AND j.block_hash=t.block_hash LIMIT 1),'not_requested'),
 'calls',coalesce((SELECT jsonb_agg(jsonb_build_object('path',trace_path,'type',kind,'from','0x'||encode(from_address,'hex'),
 'to','0x'||encode(to_address,'hex'),'value',value::text,'gas_used',gas_used::text,'error',error,
 'input','0x'||encode(input,'hex'),'output','0x'||encode(output,'hex')) ORDER BY trace_index) FROM calls),'[]'),
 'logs',coalesce((SELECT jsonb_agg(jsonb_build_object('index',log_index,'address','0x'||encode(emitter,'hex'),
 'topics',array_remove(ARRAY['0x'||encode(topic0,'hex'),'0x'||encode(topic1,'hex'),'0x'||encode(topic2,'hex'),'0x'||encode(topic3,'hex')],NULL),
 'data','0x'||encode(data,'hex')) ORDER BY log_index) FROM events),'[]'),
 'transfers',coalesce((SELECT jsonb_agg(jsonb_build_object('contract','0x'||encode(contract,'hex'),'standard',standard,
 'from','0x'||encode(sender,'hex'),'to','0x'||encode(recipient,'hex'),'id',token_id::text,'amount',amount::text,
 'log_index',log_index,'batch_index',batch_index) ORDER BY log_index,batch_index)
 FROM token_transfers x WHERE x.block_hash=t.block_hash AND x.tx_index=t.tx_index),'[]'))
FROM target t
