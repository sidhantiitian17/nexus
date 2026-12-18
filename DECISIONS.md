# Decisions

Keep stock Chromium page scheduling by default. Expose the measured
post-input deferral change explicitly since it can reorder paint and page
callbacks. Reject automatic action retry. Only read-only verification
may be checkpointed. Exclude spinning and split waits from production
after inconsistent idle results. See bench/PHASE4.md.

Retain Browse capture and guarded fill as opt-ins. Reuse the single-call
CSS lookup across native actions. Keep browser inputs sequential to observe
acknowledgments and preserve verification. No evidence warrants Chromium
maintenance or a change of transport. See bench/PHASE3.md.

- Keep the imported helpers opt-in. Their capture semantics differ from the default and the real form workflow has no clear advantage over A.
- Cache the installation per CDP context. Never cache live selector results across actions. Mutation records alone miss CSS visibility, viewport and property changes.
- Keep the 20 ms dynamic form timer and the hit test in comparative benchmarks. Report target misses directly.

- Keep the private pipe and independent supervisor grants. Link Browse only in bench/browse-driver. See research/BROWSE-AUDIT.md.
- Document IDs identify a local semantic scope. Only fresh action references authorize target lookup. Discovery deltas never preserve an old handle.
- Use temporary Codex implementation authorization during the Antigravity quota outage only.

- Use Rust and direct CDP pipes for production. Keep Playwright for comparisons and regression coverage.
- Keep Antigravity command grants scoped on unconfined hosts. The sandbox flag alone did not demonstrate host isolation.

- Reuse host Chrome. Antigravity needs the explicit /opt/google/chrome workspace root because both /usr/bin links otherwise dangle. Never weaken the Chrome sandbox.
- Separate local protocol measurements from verified browser actions. A startup failure cannot count as a timing sample.
- Use project checkpoints for continuity. The installed agy CLI could not write its native conversation store and no supported relocation setting was verified. A log file alone does not restore conversations.
