"""Requires an empty disposable PostgreSQL 17 database with all migrations applied."""
import os
import subprocess
from concurrent.futures import ThreadPoolExecutor

def sql(statement):
    return subprocess.check_output(["psql", os.environ["DATABASE_URL"], "-v", "ON_ERROR_STOP=1",
                                    "-XqAtc", statement], text=True).strip()

assert sql("select not exists(select from blocks) and not exists(select from addresses)") == 't'
sql("""
insert into blocks(hash,height,parent_hash,canonical)
select decode(lpad(to_hex(n),64,'0'),'hex'),n,decode(lpad(to_hex(n-1),64,'0'),'hex'),true
from generate_series(1,10)n;
insert into addresses(address) select decode(lpad(to_hex(n),40,'0'),'hex') from generate_series(1,17)n;
insert into token_registry select address from addresses where get_byte(address,19)=17;
""")

def write(wallet, height, amount, token_id='null'):
    sql(f"""insert into balance_snapshots(address,contract,token_id,block_hash,height,value)
    select a.address,t.contract,{token_id},b.hash,b.height,{amount}
    from addresses a cross join token_registry t cross join blocks b
    where get_byte(a.address,19)={wallet} and b.height={height}""")

with ThreadPoolExecutor(8) as pool:
    list(pool.map(lambda i: write(i,5,5),range(1,17)))
    assert sql("select holders from token_holder_counts") == '16'
    list(pool.map(lambda h: write(1,h,h),[10,9,6,7,8]))
    assert sql("select value from token_current_balances where get_byte(address,19)=1") == '10'
    before=sql("select count(*) from chain_events")
    write(1,1,1)
    assert sql("select count(*) from chain_events")==before
    list(pool.map(lambda i: write(1,8,1,i),range(8)))
    assert sql("select holders from token_holder_counts")=='16'
    list(pool.map(lambda i: write(i,6,0),range(2,17)))
    assert sql("select holders from token_holder_counts")=='1'
sql("update blocks set canonical=false where height>5")
assert sql("select holders from token_holder_counts")=='16'
assert sql("select count(*) from token_current_balances where block_height=5 and value=5")=='16'
assert sql("select count(*) from positive_slots where slots<>1")=='0'
assert sql("select count(*) from address_statistics where token_balances_count<>1")=='0'
print("PASS: concurrent holder counts, stale snapshots, event suppression, multiple IDs and rewind")
