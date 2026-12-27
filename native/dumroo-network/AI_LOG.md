# AI log

AI assistance was used to turn the hackathon requirements into a small offline implementation plan, draft the Rust API and attack tests, and review the source for gaps.

The first test run was red because the test crate did not yet exist (`unresolved import dumroo_agent_network`). After the first implementation it went green. Review then caught that the first version selected a team up front and calculated the same summary twice, so that design was replaced with three typed stage handlers and an independent audit algorithm. Review also caught that an ID-only credential accessor could mint a proof; it was replaced by `authenticate(id, secret)`, with invalid-secret and forged-identity tests.

AI-generated choices that were changed or rejected:

- Replaced a generic integer summary task with expense reconciliation so the agents can detect duplicate transaction IDs and budget overruns.
- Rejected model calls and network services because the challenge permits deterministic code and the demo needs made-up data only.
- Rejected describing the local HMAC and owner mapping as decentralized identity; the demo's trust root is the local process and its configured test profiles.
- Added a stop check between handler stages and removed report output on a stopped task so an unfinished result is not presented as complete.

All attack identities, expense records, owner labels, and keys are local test fixtures. No real account or user data was used.
