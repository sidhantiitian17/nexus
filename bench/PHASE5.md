# Phase 5 verification

[Long-session results](phase5/long-sessions.json) cover 20 isolated Chromium
sessions on a loopback fixture, with five concurrent clients. Each session
ran 50 compiled fill workflows, one resume per workflow and one final
approved submission. Trusted input events were counted on the page.
Every submission was checked and a second attempt was denied. Each of
default, fast, balanced and conservative modes accounted for 250 iterations.
All 1,000 iterations and resumes succeeded. Model calls were zero.

Times include native policy checks, input, configured pacing, verification
resume and JSONL overhead. Per-session CPU derives from visible process
tree tick differences. RSS is for the client. The fixture was synthetic.
These results do not establish safety for third-party accounts.

A separate stress run aiming for 1,000 fresh browser launches stopped with
an incomplete report. Its last progress line showed 880 attempts and four
errors. There is no final result for that workload. Do not treat the
long-session measurements as 1,000 independent submissions.

Run after the native release build and Python benchmark setup.

```sh
python3 bench/phase5_checks.py
python3 bench/human.py --check
python3 bench/long_sessions.py
```

The separate stress harness takes the binary path and iteration count.
Start with a small sample before allocating many browser processes.

```sh
python3 bench/endurance.py .nexus/runtime/target/release/nexus 8
```
