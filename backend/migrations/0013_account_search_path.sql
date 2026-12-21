-- 0009 replaced cl_address / added cl_public_tags and dropped the function-level
-- search_path set in 0008. cl_account keeps public off its path, so watchlist
-- reads then fail with "function cl_hex(bytea) does not exist".
ALTER FUNCTION public.cl_address(bytea) SET search_path=pg_catalog,public,pg_temp;
ALTER FUNCTION public.cl_public_tags(bytea) SET search_path=pg_catalog,public,pg_temp;
ALTER FUNCTION public.cl_hex(bytea) SET search_path=pg_catalog,public,pg_temp;
