# Engineering queue

- Preserve the sandbox and default page ordering. Eager input stays opt-in.
- Extend typed workflows with durable cross-session checkpoints and richer event routing.
- Separate credential provisioning from model-visible data. Require reviewed
  endpoint contracts, independent grants and human authentication.
- Verify interruption, navigation failures, handoff, retries, session isolation
  and duplicate prevention under fresh-browser stress. The 1,000 warm iterations passed.
- Wire authorized model adapters and independent result verification.
- Keep stock phase timings as baselines. Idle scheduling and cold navigation
  remain open. See bench/PHASE4.md.
