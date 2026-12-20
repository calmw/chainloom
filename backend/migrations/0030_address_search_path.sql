-- 0026 replaced cl_address and reset the function-level path set by 0012.
-- Private account functions deliberately exclude public from their own path.
ALTER FUNCTION public.cl_address(bytea) SET search_path=pg_catalog,public,pg_temp;
