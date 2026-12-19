ALTER FUNCTION cl_address(bytea) SET search_path=pg_catalog,public,pg_temp;
-- Private data is reachable only through a credential-scoped function.
CREATE SCHEMA cl_private;
REVOKE ALL ON SCHEMA cl_private FROM PUBLIC;
CREATE TABLE cl_private.users (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,name text NOT NULL UNIQUE,
 credential bytea NOT NULL UNIQUE,active boolean NOT NULL DEFAULT true
);
CREATE TABLE cl_private.entries (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,owner_id bigint REFERENCES cl_private.users ON DELETE CASCADE,
 kind text NOT NULL CHECK(kind IN ('watchlist','tags/address','tags/transaction','api_keys')),
 name text NOT NULL CHECK(length(name) BETWEEN 1 AND 100),target text NOT NULL,
 credential bytea UNIQUE, UNIQUE(owner_id,kind,target)
);
CREATE FUNCTION cl_private.issue_account(display_name text) RETURNS text
LANGUAGE plpgsql SET search_path=pg_catalog,cl_private AS $$
DECLARE secret text:=gen_random_uuid()::text||gen_random_uuid()::text;
BEGIN
 INSERT INTO users(name,credential) VALUES(display_name,sha256(convert_to(secret,'UTF8')));
 RETURN secret;
END $$;
REVOKE EXECUTE ON FUNCTION cl_private.issue_account(text) FROM PUBLIC;

CREATE FUNCTION cl_account(auth bytea, resource text, verb text, entry_id bigint, body jsonb)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,cl_private,pg_temp AS $$
DECLARE uid bigint; result jsonb; secret text; dest text; label text:=trim(body->>'name'); master_key boolean;
BEGIN
 SELECT id INTO uid FROM users WHERE credential=auth AND active;
 master_key:=uid IS NOT NULL;
 IF NOT master_key THEN
  SELECT u.id INTO uid FROM entries e JOIN users u ON e.owner_id=u.id
    WHERE u.active AND e.kind='api_keys' AND e.credential=auth;
  IF uid IS NULL OR resource='api_keys' OR verb<>'GET' THEN RETURN NULL; END IF;
 END IF;
 IF resource='info' AND verb='GET' THEN
  SELECT jsonb_build_object('name',name,'nickname',name,'avatar',null,'address_hash',null,'email',null)
   INTO result FROM users WHERE id=uid;
  RETURN result;
 END IF;
 IF resource='transactions' AND verb='GET' THEN
  SELECT coalesce(jsonb_agg(item ORDER BY height DESC,tx_index DESC),'[]') INTO result FROM (
   SELECT t.item,t.height,t.tx_index FROM public.explorer_txs t WHERE EXISTS(
    SELECT FROM entries e WHERE owner_id=uid AND kind='watchlist' AND
      (decode(substr(e.target,3),'hex')=t.from_address OR decode(substr(e.target,3),'hex')=t.to_address))
    ORDER BY t.height DESC,t.tx_index DESC LIMIT 50) txs;
  RETURN jsonb_build_object('items',result,'next_page_params',null);
 END IF;
 IF resource NOT IN ('watchlist','tags/address','tags/transaction','api_keys') THEN RETURN NULL; END IF;
 IF verb='GET' THEN
  SELECT coalesce(jsonb_agg(jsonb_build_object('id',id,'name',name)||
   CASE kind WHEN 'api_keys' THEN jsonb_build_object('api_key',target)
   WHEN 'tags/transaction' THEN jsonb_build_object('transaction_hash',target)
   ELSE jsonb_build_object('address_hash',target,'address',public.cl_address(decode(substr(target,3),'hex'))) END ORDER BY id DESC),'[]')
   INTO result FROM entries WHERE owner_id=uid AND kind=resource;
  IF resource='api_keys' THEN RETURN result; END IF;
  RETURN jsonb_build_object('items',result,'next_page_params',null);
 ELSIF verb='DELETE' THEN
  DELETE FROM entries WHERE id=entry_id AND owner_id=uid AND kind=resource;
  RETURN jsonb_build_object('deleted',FOUND);
 END IF;
 IF label IS NULL OR length(label) NOT BETWEEN 1 AND 100 THEN RETURN '{"invalid":true}'; END IF;
 IF verb='PUT' THEN
  UPDATE entries SET name=label WHERE id=entry_id AND owner_id=uid AND kind=resource;
  RETURN jsonb_build_object('updated',FOUND);
 END IF;
 IF verb<>'POST' THEN RETURN NULL; END IF;
 PERFORM FROM users WHERE id=uid FOR UPDATE;
 IF (SELECT count(*) FROM entries WHERE owner_id=uid AND kind=resource)>=100 THEN RETURN '{"invalid":true}'; END IF;
 IF resource='api_keys' THEN
  secret:=gen_random_uuid()::text||gen_random_uuid()::text;
  dest:=left(secret,8)||'...';
 ELSIF resource='tags/transaction' THEN
  dest:=lower(body->>'transaction_hash');
  IF dest IS NULL OR dest !~ '^0x[0-9a-f]{64}$' THEN RETURN '{"invalid":true}'; END IF;
 ELSE
  dest:=lower(body->>'address_hash');
  IF dest IS NULL OR dest !~ '^0x[0-9a-f]{40}$' THEN RETURN '{"invalid":true}'; END IF;
 END IF;
 INSERT INTO entries(owner_id,kind,name,target,credential) VALUES(uid,resource,label,dest,sha256(convert_to(secret,'UTF8')))
 ON CONFLICT DO NOTHING RETURNING id INTO entry_id;
 IF entry_id IS NULL THEN RETURN '{"invalid":true}'; END IF;
 RETURN jsonb_strip_nulls(jsonb_build_object('id',entry_id,'name',label,'api_key',secret));
END $$;
REVOKE EXECUTE ON FUNCTION cl_account(bytea,text,text,bigint,jsonb) FROM PUBLIC;
