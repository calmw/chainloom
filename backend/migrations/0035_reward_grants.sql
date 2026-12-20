-- Reward helpers read uncle headers; the API role does not own that table.
ALTER FUNCTION block_reward_parts(bytea) SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp;
GRANT SELECT ON uncle_headers TO chainloom_api;
