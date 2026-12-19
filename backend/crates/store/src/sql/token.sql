WITH recent AS (
 SELECT t.*,b.height,i.tx_hash FROM token_transfers t
 JOIN blocks b ON b.hash=t.block_hash AND b.canonical
 JOIN tx_inclusions i USING(block_hash,tx_index)
 WHERE contract=$1
 ORDER BY height DESC,tx_index DESC,log_index DESC,batch_index DESC LIMIT 20
)
SELECT jsonb_build_object('contract','0x'||encode($1,'hex'),
 'metadata',(SELECT jsonb_build_object('name',name,'symbol',symbol,'decimals',decimals,
 'total_supply',total_supply::text,'height',source_height) FROM tokens WHERE contract=$1),
 'transfers',coalesce((SELECT jsonb_agg(jsonb_build_object('standard',standard,'height',height,
 'tx_hash','0x'||encode(tx_hash,'hex'),'log_index',log_index,'batch_index',batch_index,
 'from','0x'||encode(sender,'hex'),'to','0x'||encode(recipient,'hex'),
 'token_id',token_id::text,'amount',amount::text)
 ORDER BY height DESC,tx_index DESC,log_index DESC,batch_index DESC) FROM recent),'[]'))
WHERE EXISTS(SELECT FROM recent) OR EXISTS(SELECT FROM tokens WHERE contract=$1)
