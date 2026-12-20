# Desktop runtime profiling — 2026-12-19

Runtime (dynamic) profiling of the desktop app on Windows, complementing the
static audits in `performance-audit-2026-12-17.md` and
`bug-hunt-2026-12-18.md`. All measurements are of `dist/databeam_windows-x64.exe`
(release profile: opt-level 3, fat LTO, codegen-units 1) unless noted.

## Method and tooling limits (read first)

Standard Windows CPU profilers were unavailable in this environment:

- `samply` 0.13.1 (downloaded) requires the Windows Performance Toolkit's
  `xperf.exe` — not installed (checked PATH and
  `C:\Program Files (x86)\Windows Kits\10\Windows Performance Toolkit\`).
- Session is not elevated, so installing WPT / kernel ETW profiling was not
  possible; `cdb`/`wpaexporter` are also absent.

Fallback: a custom unprivileged sampling profiler
(`investigations/profiling/tools/sampler.py` + `stackwalk.py` + `pdbsyms.py`):

- Every 100 ms, each thread of the target is suspended briefly
  (`SuspendThread` + `GetThreadContext`), `GetThreadTimes` CPU deltas are
  computed, and a stack is walked **only for threads that consumed CPU in that
  interval**. The stack is weighted by that thread's CPU-time delta
  (ms-weighting). Idle/waiting threads therefore contribute ~0 — this
  approximates on-CPU sampling. Weighting granularity is the 100 ms tick and
  `GetThreadTimes` resolution.
- Unwinding is manual AMD64 `.pdata` / `UNWIND_INFO` decoding via
  `ReadProcessMemory` (DbgHelp `StackWalk64` failed opaquely in this setup).
- Symbolication: system DLLs via DbgHelp `SymFromAddr` (Microsoft symbol
  server). The app module uses a custom PDB parser (`pdbsyms.py`): DbgHelp
  refuses to load rustc-produced PDBs in this environment — the module
  registers with `SymType=SymNone` even after an explicit `SymLoadModuleEx`
  (GUID/age verified matching by hand), reproduced on a minimal rustc test
  exe too. The parser extracts LPROC32/GPROC32/PUB32 records directly from
  MSF streams (19,126 entries for the app, already-demangled Rust names).

Two symbol problems were found and worked around:

1. The release PDB contains **no function symbols at all** (verified by byte
   search of every stream: zero occurrences of known function names; DbgHelp
   `SymFromAddr` returns `ERROR_INVALID_ADDRESS` for app addresses). Isolation
   testing with a minimal rustc program showed the lever is **debuginfo**, not
   strip: `strip=none` alone still yields a symbol-less PDB, while
   `strip=none` + `debuginfo=2` contains the names. (Release profile has
   `debug=false` by default; `strip=true` compounds it.) A profiling build was
   therefore made with identical optimization but
   `CARGO_PROFILE_RELEASE_DEBUG=2` + `CARGO_PROFILE_RELEASE_STRIP=false`
   (env overrides, no committed change).
2. The dist exe's module name (`databeam_windows-x64.exe`) does not match the
   PDB file name (`databeam.pdb`), so an alias copy under the exe's name is
   kept in the symbol directory (used by both DbgHelp and the parser).
   (DbgHelp's `SYMBOL_INFO` name field also sits at offset 84, not 88.)

GUI-driven scenarios (in-app transfer, Settings relay-check button) could not
be automated in this session: the `computer-use` skill failed to load twice,
and per harness rules `cua` input may not be used without it. Busy-path
scenarios below therefore use the app's release-mode live tests
(`cargo test --release -- --ignored`), which drive the same backend code
(relay probes, croc send/receive plumbing) without GUI input. This excludes
egui repaint/upload costs during a GUI transfer — process counters during
those tests still bound the backend cost.

Raw data: `investigations/profiling/*.json` (weighted samples),
`*.folded.txt` (symbolicated folded stacks).

## Environment

- Windows, user `DEVIANT-343\Deviant-343` (not elevated)
- rustc/cargo 1.93.1, Python 3.12 (sampler host)
- App commit at profiling time: `fe512bf` (+ local profiling build only)
- Machine: see `ws_series` in raw JSON for working-set over time

## Results

### 1. Idle (no interaction)

20 s process-counter run, then two 8 s stack-sampler runs:

| Metric | Value |
|---|---|
| CPU (process counters, 20 s) | 0.016 core-seconds total = **0.08% of one core** (one 16 ms tick in 20 s) |
| CPU (thread-weighted sampler, 8 s ×2) | Run A: 2 busy samples / 31.2 weighted ms (0.4% core). Run B: 0 busy samples |
| Working set | 75.8 MB, flat |
| Threads / handles | 29 / 431, flat for 20 s |

Interpretation: at idle the app is effectively free. The 100/300/500 ms
repaint throttling audited statically does hold at runtime — no spin, no
periodic wake storm. The rare busy tick (≤31 ms weighted in one 100 ms
interval) is consistent with a periodic timer (relay monitor / update poll),
not a loop.

### 2. Startup burst

6 s sampler run starting at process launch (history load, relay manifest
fetch, first frames):

- Total weighted CPU: **~94–109 ms across runs (0.013–0.018 cores over 6 s)**,
  2–3 busy samples. Startup CPU work is small; the process reaches its idle
  wait state almost immediately (dominant stacks are message-wait:
  `NtUserMsgWaitForMultipleObjectsEx`, `ZwWaitForMultipleObjects`).
- App frames were present (`databeam_windows-x64.exe+0xfe5a21` →
  `... +0x51e92b`) but unresolvable by name in the shipped PDB (see above);
  the symbol-enabled rebuild re-run is in §3.

### 3. Symbol-enabled startup re-run

Same 6 s window against the debuginfo=2 profiling build
(`target/release/databeam.exe`, identical optimization), now with named app
frames via the PDB parser (`pdbsyms.py`; 19,126 function entries):

- Total weighted CPU: **109 ms over 6 s (0.018 cores)**, 2 busy samples.
- Dominant stack (78 weighted ms): the main thread already parked in the
  message pump — `databeam::main+0x1cab` →
  `winit::platform_impl::windows::event_loop::wait_for_messages_impl+0x1db` →
  `NtUserMsgWaitForMultipleObjectsEx`. I.e. by the time the sampler's first
  weighted tick lands, startup work (window/tray/GL init, history load,
  manifest fetch kickoff) is essentially done; the remaining "busy" weight is
  kernel time entering that wait.
- One 31 ms sample is a single frame in `ZwCreateThreadEx` (worker spawn
  during init; walk truncated at the thread-entry stub).
- Earlier unresolved runs also showed tray-icon init
  (`Shell_NotifyIconW` via `SendMessageTimeoutW`, 31 ms) and NVIDIA GL driver
  init (`nvoglv64.dll`, 16 ms) in the same window.

Conclusion for startup: **~0.1 s of CPU, no hotspot** — init is dominated by
waiting on the shell/GL/driver, not by app computation. History decrypt load
is not visible as a multi-100 ms burst at this history size.

### 4. Live relay/public checks (`desktop_live_public_relay_checks`)

Release-mode run of the ignored live test (real DNS/TCP probes against the
public relay manifest, `check_public_croc_relays`):

- Test result: **ok in 3.74 s**. Reachable: `getcroc.com:9009` (×3 listed
  replicas), `croc.fyrastack.com:9009`, `relay.crocapp.dev:9009`,
  `129.225.84.238:9009` (esm=true), plus Iroh relay
  `usw1-1.relay.n0.iroh.link` connected.
- Sampler (40 s window; test itself finishes in 3.7 s so most ticks are
  post-exit): **78.1 weighted ms, 5 busy samples (0.002 cores)**.
- Dominant stacks are async waits, not computation:
  `mio::sys::windows::selector::SelectorInner::select2` (46.9 ms under
  `tokio::runtime::io::driver::Driver::turn`, 31.2 ms) and one
  `std::time::Instant::elapsed` sample (15.6 ms, deadline bookkeeping).
  (System-DLL leaves are offset-only in this run: the test process had
  already exited when DbgHelp symbolication ran, so `SymInitialize` failed;
  app frames via the PDB parser are unaffected.)

Interpretation: a full public-relay check storm costs the app **~0.08 s of
CPU**; its wall time is network waits inside the audited probe budgets, not
app compute. No runtime contradiction with the static probe findings.

### 5. Real croc round trip (`croc_real_text_and_file_round_trip`)

Release-mode run (real `croc.exe` sender+receiver children through a public
relay, 2 files / 512 KiB per round, two rounds):

- Test result: **ok in 50.88 s**. Throughput ~170–410 kB/s — bound by the
  public relay path, as expected.
- Sampler on the **parent test process** (40 s of the 50.9 s): **0 busy
  samples, 0 weighted ms**. At 100 ms thread-tick resolution the databeam
  parent consumed no measurable CPU while the transfer ran: it spawns the
  croc children and blocks reading their output; progress lines at
  public-relay rates are sparse, and the byte-moving work is inside the croc
  children (not sampled) and the relay.

Interpretation: at public-relay throughput there is large CPU headroom in the
parent — the reader/line-classification path (static perf finding #3) cannot
be hot at ~200 kB/s of progress output. This does **not** clear the finding
for LAN/local-relay transfers, where line rate and repaint rate scale with
throughput; that case still needs a local-relay profile (see Conclusions).
GUI repaint cost during transfer remains unprofiled (§Method limits).

### 6. Local-relay password verification (`relay_password_verification_against_local_relay`)

Release-mode run (spawns a local croc relay, reconciles custom relay
passwords against it):

- Test result: **ok in 1.83 s**.
- Sampler: **15.6 weighted ms, 1 busy sample** — the reconcile/poll loop
  parked in `std::thread::sleep` inside the test closure
  (`relay_password_verification_against_local_relay::closure_env$0`).
  Negligible app CPU; the relay child does the work.

Interpretation: password-reconcile probing is poll-and-sleep in the app,
consistent with the static reading. No CPU concern.

## Conclusions

Runtime measurements align with the static audits and found **no CPU hotspot
in the app at public-network rates**:

| Scenario | App CPU (weighted) | Dominant cost |
|---|---|---|
| Idle, 20 s | 0.016 core-s (~0.08% of 1 core) | nothing — parked |
| Startup, 6 s | ~0.11 s | shell/GL/driver waits |
| Public relay checks (3.7 s test) | 0.078 s | tokio/mio network waits |
| Croc transfer via public relay (50.9 s test) | ~0 in parent (40 s window) | croc children + relay |
| Local relay verify (1.8 s test) | 0.016 s | poll sleep |

1. **Idle/startup/probe/parent-transfer CPU are all effectively zero** —
   measured costs are waits (message pump, tokio selector, child processes,
   relay network), not computation. The static repaint-throttle and
   probe-budget fixes hold at runtime; nothing here contradicts findings
   B1–B4 or the perf list.
2. **Unmeasured regimes remain the risk area**, exactly where the static
   audit pointed: (a) high-throughput LAN/local-relay transfers, where croc
   progress-line rate and the 100 ms repaint cadence scale together —
   profile with a local relay and a ≥512 MB file; (b) very large histories,
   where startup decrypt (finding #11 path) is paid in full before first
   frame. Neither was profiled here (no GUI automation available; local
   histories on this machine are small).
3. **GUI repaint during transfer is still unprofiled.** When the
   `computer-use` skill loads, rerun: local croc relay + databeam GUI send of
   a large file, sampler on the databeam parent, look for
   `observe_line`/reader and egui paint stacks. The sampler/PDB-parser
   toolchain in `investigations/profiling/tools/` is ready for that run.
4. **Tooling note for releases:** the shipped PDB contains no symbols
   (`debug=false`), so field crash stacks for release builds are
   offset-only. If symbolized field reports matter, retain the PDB from a
   `debuginfo=1`+ build as a private artifact (not shipped in the exe).
   No committed profile change is proposed by this profiling alone.

Raw artifacts: `investigations/profiling/*.json` + `*.folded.txt`
(idle, startup, startup-sym, live-relay-checks, live-croc-roundtrip,
live-local-verify); tools in `investigations/profiling/tools/`.
