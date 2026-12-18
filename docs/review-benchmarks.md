# Historical Codegraph review benchmarks

## Builds and inputs

The baseline is d65a986. The reviewed build is 3a3c50e. Both use release builds on macOS. Patchbay
is a clean source snapshot of 5d59fb134092b9d8c0622f146ddc183a19713932 with 118 indexed files. The
toolchain consists of rust-analyzer 1.100.1 and TypeScript 7.0.2. No dependency install, repository
edits or global cache flush took place in Patchbay.

## Load

Each build used a fresh temporary directory, an isolated deterministic Python LSP peer and one
worker. The peer returned the requested definition location. Each of the 1,000 CLI processes queried
one of 256 different 128 KiB files. Each response had to contain the exact expected location. The
next 100 queries each followed an edit in the same workspace. The test checked that the peer
restarted for each edit and that the worker PID stayed unchanged. Both workers exited on idle
expiry. The CLI used a four-second idle timeout and disabled the index to isolate the session.

| Metric | Baseline | Reviewed |
| --- | ---: | ---: |
| Successful queries and edit checks | 1,100 | 1,100 |
| Median query, ms | 10.286 | 10.389 |
| p95 query, ms | 15.278 | 14.606 |
| Median after edit, ms | 36.926 | 40.056 |
| p95 after edit, ms | 50.884 | 51.727 |
| Worker RSS after 100 requests, MiB | 20.78 | 17.44 |
| Worker RSS after 256 requests, MiB | 43.14 | 19.09 |
| Worker RSS after 500 requests, MiB | 16.70 | 20.97 |
| Worker RSS after 1,000 requests, MiB | 16.73 | 21.63 |
| Worker RSS after 100 edits, MiB | 18.36 | 8.13 |
| Watchers for Python and TypeScript together | 2 | 1 |
| Median peak RSS of an incremental update, MiB | 64.36 | 53.13 |

Worker RSS is resident process memory from ps at selected points. Sampling excludes child processes
and depends on allocator behavior and OS memory pressure. The increase at 1,000 requests warrants
monitoring. This experiment cannot establish a leak rate. A separate two-language test verified that
a watcher still published an edit after the first worker stopped and exited after the last.

For the incremental update, 600 TypeScript files contained 36,000 functions. The first update added
one file and the next two changed just that file. The table reports the median maximum resident set
size from three invocations of /usr/bin/time -l. Each update retained 36,000 calls.

## Patchbay

Each trial used a fresh snapshot and temporary cache. The two builds alternated order across tasks
and trials. The static index was ready before each cold query. The next invocation used saved trees.
Removing only the temporary tree entries and calling start prepared a warm query. P0 warmed Rust. P1
warmed both languages. Logs verified actual server starts, reuse and saved hits. Times include CLI
launch and exclude setup. The small sample and uncontrolled OS caches limit interpretation of
differences.

Each request asked for depth four in compact mode with a 2,000 token estimate. P0 covered project
persistence and the Pi support check. P1 covered the hook path and its frontend reader.

| Task | Mode | Baseline, ms | Reviewed, ms | Change |
| --- | --- | ---: | ---: | ---: |
| P0 | Cold | 9066.20 | 8957.20 | -1.2% |
| P0 | Warm | 1031.46 | 1498.57 | +45.3% |
| P0 | Saved | 17.71 | 17.95 | +1.4% |
| P1 | Cold | 9204.06 | 11547.07 | +25.5% |
| P1 | Warm | 931.94 | 1000.75 | +7.4% |
| P1 | Saved | 61.46 | 58.35 | -5.1% |

The table shows three-run medians for 36 successful CLI invocations. All results matched the
baseline by sorted lines with duplicates preserved. Output sizes were 1,317 bytes for P0 and 1,303
bytes for P1. Both graphs had 585 function bodies, 1,556 resolved direct call sites and 1,093
distinct directed pairs. A separate comparison checked each resolved endpoint and position.

The changes reduced peak index memory. The CLI timing results are mixed. Cold P1 spent a median 8.25
s starting rust-analyzer on the baseline and 10.20 s on the reviewed build. The warm P0 range rose
from 0.94–1.09 s to 1.22–2.71 s. The worker reused its server in all warm runs. These observations
locate the delays but do not isolate the cause.

## Agent runs

Only the reviewed build ran new agents. The previous GPT-6.2 Sol Low runs used Codegraph 4c0e93b.
This historical comparison has a different baseline from the paired CLI measurements above. Each run
used Codex CLI 0.178.0, an isolated copy, a ready index, cold servers and the same task prompt
except for the executable path. The two sessions ran sequentially. Source hashes matched after
completion. Manual scoring used the original checklist and was not blinded.

| Task | Build | Score | Total tokens | Excluding cached input | Shell commands | Seconds |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| P0 | 4c0e93b | 10/10 | 242,698 | 26,003 | 8 | 65.45 |
| P0 | 3a3c50e | 10/10 | 286,137 | 26,617 | 10 | 71.27 |
| P1 | 4c0e93b | 25/25 | 263,535 | 34,385 | 8 | 77.54 |
| P1 | 3a3c50e | 25/25 | 218,194 | 35,823 | 16 | 71.82 |

P0 covered four direct callers, both release paths, reloads, crash risk, package detection, snapshot
paths, counts, scope checks and tests. P1 covered six production call sites, validation, stale
changes, writes, refresh, scope policy, ownership rollback and external edits. Scores measure
checklist coverage. They do not guarantee every assertion is correct.

Total tokens count all input and output over the turn, including repeated cached inputs. The second
count subtracts cached input. Neither number measures peak context or subscription cost. One
observation per task and build cannot establish a change in model efficiency.
