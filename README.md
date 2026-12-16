lb - LDAP benchmarking tool like an Apache Bench
================================================

lb is simple benchmarking tool for LDAP Server.
This tool is designed to allow perform by command line such as Apache Bench.

## Benchmarking scenario

*There are some specification changes from version 2.0.0 onwards. Please check the usage.*

ADD benchmarking adds entries sequentially with `cn=0, cn=1, cn=2, ...`, distributed across concurrent tasks.
Each task handles a specific range of entries to ensure exact total request counts.

For example, with `-n 10 -c 2`:
- Task 0 adds: cn=0, cn=1, cn=2, cn=3, cn=4
- Task 1 adds: cn=5, cn=6, cn=7, cn=8, cn=9

DELETE benchmarking follows the same pattern. Therefore:
- ADD benchmarking
- Various operation benchmarking
- DELETE benchmarking

The above scenario cleans up the entry database, allowing repeated execution.

## Build

~~~
$ cargo build -r
~~~

## Usage

### Base subcommand

* Add base entry
~~~
$ lb base -b 'dc=example,dc=com' ldap://localhost/
~~~
This command add base entry.

### ADD Benchmarking

~~~
$ lb add -c 10 -n 1000 ldap://localhost/
~~~

This command adds 1000 entries with 10 concurrent tasks.
Each task handles a specific range of sequential entries.

For example, with `-c 2 -n 10`:
- Task 0 (tid=0) adds: cn=0, cn=1, cn=2, cn=3, cn=4
- Task 1 (tid=1) adds: cn=5, cn=6, cn=7, cn=8, cn=9

Entry format:
~~~
dn: cn=${INDEX},dc=example,dc=com
cn: ${INDEX}
sn: ${TASK_ID}
objectClass: person
userPassword: password
~~~

Use --uuid option if you want to use UUID for cn.
~~~
$ lb add -c 10 -n 1000 --uuid ldap://localhost/
~~~

~~~
dn: cn=${UUID},dc=example,dc=com
cn: ${UUID}
sn: ${TASK_ID}
objectClass: person
userPassword: password
~~~

### DELETE Benchmarking

~~~
$ lb delete -c 10 -n 1000 ldap://localhost/
~~~

This command makes 1000 delete requests with 10 concurrent tasks.
Each task handles a specific range of sequential entries.

For example, with `-c 2 -n 10`:
- Task 0 deletes: cn=0, cn=1, cn=2, cn=3, cn=4
- Task 1 deletes: cn=5, cn=6, cn=7, cn=8, cn=9

DNs being deleted:
~~~
cn=0,dc=example,dc=com
cn=1,dc=example,dc=com
...
cn=999,dc=example,dc=com
~~~

### BIND Benchmarking

* BIND Benchmarking with single entry

~~~
$ lb bind -c 10 -n 1000 ldap://localhost/
~~~
This command makes 1000 bind requests with 10 concurrent tasks (100 requests per task).

* BIND Benchmarking with random entries

Each task randomly selects entries from cn=0 to cn=(n-1) for binding.

### SEARCH Benchmarking

* Search Benchmarking with random filters

~~~
$ lb search -c 10 -n 1000 -s sub ldap://localhost/
~~~

This command makes 1000 search requests with 10 concurrent tasks.
The filter is `(cn=%d)` by default.  Every `%d` is replaced with a random
entry number from 0 to n-1, drawn again for each request.

For example, with `-n 1000`, searches are performed with random filters:
~~~
(cn=0)
(cn=125)
(cn=573)
...
(cn=999)
~~~

By default the search requests no attributes (`1.1`), so only the DN of each
entry is returned.
Use `-a` to request attributes.

~~~
$ lb search -c 10 -n 1000 -a cn,sn ldap://localhost/
~~~

Use `-f` for another filter, and `-s` for the scope (`base`, `one` or `sub`).
`%t` is replaced with a time: 2000-01-01 00:00:00 UTC plus the same random
number in seconds, as a GeneralizedTime (`20000101000000Z` for entry 0).
With entries whose timestamps follow that rule, a range search finds exactly
one entry:

~~~
$ lb search -c 10 -n 1000 -f '(&(modifyTimestamp>=%t)(modifyTimestamp<=%t))' ldap://localhost/
~~~

~~~
$ lb search -c 10 -n 1000 -f '(&(objectClass=person)(cn=%d))' ldap://localhost/
~~~

A search counts as failed when the result code is not success, and also when
it returns no entry: the benchmark is meant to read entries, and an empty
result usually means that the entries were not loaded.

### MODIFY Benchmarking

~~~
$ lb modify -c 10 -n 1000 --attr sn --value modified ldap://localhost/
~~~

This command makes 1000 modify requests with 10 concurrent tasks.
Each task handles a specific range of sequential entries.

For example, with `-c 2 -n 10`:
- Task 0 modifies: cn=0, cn=1, cn=2, cn=3, cn=4
- Task 1 modifies: cn=5, cn=6, cn=7, cn=8, cn=9

DNs being modified:
~~~
cn=0,dc=example,dc=com
cn=1,dc=example,dc=com
...
cn=999,dc=example,dc=com
~~~

The value written is different for every request, so that each one really
changes the entry: the start time of the run and a counter are appended to
`--value` (`modified-1700000000-0`, `modified-1700000000-1`, ...).

### Number of entries and run time

`-n` is the number of entries the benchmark works on (`cn=0` to `cn=N-1`).
Without `-t`, it is also the number of requests.

~~~
$ lb add -c 10 -n 1000 ldap://localhost/
$ lb search -c 10 -n 1000 ldap://localhost/
~~~

Use `-t` to keep sending requests for a number of seconds.
The requests still use the entries `cn=0` to `cn=N-1`.

~~~
$ lb search -c 10 -n 1000 -t 5 ldap://localhost/
~~~

With `-t`:
- bind and search pick random entries, as they do without it.
- modify and passmod walk the range of each task and start over at its end.
- add and delete handle each entry exactly once, so they do not accept `-t`.

### Threads

The tasks run on threads of their own, one thread for each task, at most
one per CPU.  A request and its response are handled on the same thread,
so lb spends little CPU per request and adds little to the latency it
measures.

`--threads` sets the number of threads.

~~~
$ lb search -c 32 --threads 8 -n 1000 -t 5 ldap://localhost/
~~~

Keep an eye on the CPU of the client: when it is busy, lb itself limits the
results.

### Output

`-v` adds the latency percentiles and a latency histogram to the report.

`--json` prints the results as one JSON object, for scripts.
Latencies are in microseconds.

~~~
$ lb search -c 4 -n 1000 -t 1 --json ldap://localhost/
{"operation":"search","concurrency":4,"threads":4,"entries":1000,"time_limit_sec":1,"requests":12541,"success":12541,"failed":0,"errors":{},"duration_sec":1.000383,"requests_per_sec":12536.20,"time_per_request_ms":0.319076,"latency_us":{"p50":304,"p75":344,"p90":388,"p95":420,"p99":498,"p99.9":1243,"max":3167}}
~~~

### TLS

`ldaps://` URLs are supported.
TLS is implemented with rustls, so lb does not need OpenSSL.

The server certificate is verified against the system trust store.
To trust another CA, set `SSL_CERT_FILE` to its certificate.

~~~
$ SSL_CERT_FILE=ca.pem lb search -c 10 -n 1000 ldaps://ldap.example.com/
~~~

A self-signed certificate that is also a CA certificate (what
`openssl req -x509` creates by default) is rejected.
Issue the server certificate from a CA of its own instead.

### Errors

The measurement starts after all tasks have connected and bound.
If any task fails to do so, lb measures nothing and exits with status 1.

lb also exits with status 1 when any request failed.

Failed requests are counted by reason: the LDAP result code (`rc=32`),
`timeout`, `io`, `no entries` (a search that found nothing) or `error`.
The report shows the counts, and `--json` has them in `errors`.
Only the first ten failures are printed in full.

~~~
$ lb modify -c 4 -n 2000 --json ldap://localhost/
task[2]: request failed: rc=32
...
{"operation":"modify",...,"requests":2000,"success":1000,"failed":1000,"errors":{"rc=32":1000},...}
~~~

A request that has no response after 60 seconds fails with `timeout`, and
the task goes on with the next one.  `--timeout` sets the number of seconds;
`--timeout 0` waits forever.

## Null server

`server/null` is an LDAP server that answers success to every request
without looking at it, and returns one entry for every search.  It is much
faster than a directory server, so a benchmark against it measures lb
itself: how many requests lb can send, and how much CPU it spends on each.

~~~
$ cd server/null && cargo build --release
$ ./target/release/lb-null-server 0.0.0.0:3890 &
$ lb search -c 128 -t 10 ldap://localhost:3890/
~~~

## TODO
* modrdn benchmarking
