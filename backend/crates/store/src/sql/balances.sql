WITH ranked AS (
 SELECT *,row_number() OVER(ORDER BY height DESC,contract,token_id) n
 FROM current_balances WHERE address=$1 ORDER BY height DESC,contract,token_id LIMIT 101
)
SELECT jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object(
 'contract','0x'||encode(contract,'hex'),'token_id',token_id::text,'value',value::text,
 'height',height,'block_hash','0x'||encode(block_hash,'hex')) ORDER BY n)
 FILTER(WHERE n<=100),'[]'),'truncated',count(*)>100) FROM ranked
