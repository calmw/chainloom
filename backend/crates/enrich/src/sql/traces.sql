INSERT INTO internal_transactions(block_hash,tx_index,trace_index,trace_path,kind,from_address,to_address,value,gas_used,input,output,error)
SELECT $1,pos,idx,path,kind,decode(src,'hex'),decode(dst,'hex'),amount,gas,decode(input,'hex'),decode(output,'hex'),error
FROM jsonb_to_recordset($2) AS x(pos int,idx int,path int[],kind text,src text,dst text,amount numeric,gas numeric,input text,output text,error text)
ON CONFLICT DO NOTHING
