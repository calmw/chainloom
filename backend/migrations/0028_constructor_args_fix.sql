-- 0027 counted the CBOR type byte after the solc marker twice, so constructor arguments were never split off.
CREATE OR REPLACE FUNCTION solidity_constructor_args(input bytea) RETURNS bytea
LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE AS $$
DECLARE
 marker bytea := decode('64736f6c6343','hex');
 pos int;
 meta_end int;
 cbor_len int;
 cbor_start int;
BEGIN
 IF input IS NULL OR octet_length(input) < 11 THEN
  RETURN NULL;
 END IF;
 pos := octet_length(input) - octet_length(marker) + 1;
 WHILE pos > 0 LOOP
  EXIT WHEN substring(input FROM pos FOR octet_length(marker)) = marker;
  pos := pos - 1;
 END LOOP;
 IF pos <= 0 OR octet_length(input) < pos + 10 THEN
  RETURN NULL;
 END IF;
 meta_end := pos + 10;
 cbor_len := get_byte(input, pos + 8) * 256 + get_byte(input, pos + 9);
 cbor_start := meta_end - 2 - cbor_len;
 IF cbor_len < octet_length(marker) OR cbor_start < 0
    OR position(marker IN substring(input FROM cbor_start + 1 FOR cbor_len)) = 0 THEN
  RETURN NULL;
 END IF;
 IF meta_end = octet_length(input) THEN
  RETURN NULL;
 END IF;
 RETURN substring(input FROM meta_end + 1);
END $$;
