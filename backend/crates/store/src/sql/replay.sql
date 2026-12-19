SELECT tx_index,log_index,jsonb_build_object(
 'address','0x'||encode(emitter,'hex'),'data','0x'||encode(data,'hex'),
 'topics',array_remove(ARRAY['0x'||encode(topic0,'hex'),'0x'||encode(topic1,'hex'),
 '0x'||encode(topic2,'hex'),'0x'||encode(topic3,'hex')],NULL))
FROM logs WHERE block_hash=$1 AND topic0 IS NOT NULL ORDER BY tx_index,log_index
