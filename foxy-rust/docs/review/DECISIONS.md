# Decisions needed from the user

Fixes that need approval (new dependency, stored-data format change, large
design change, irreversible) are **not** done; they are recorded here with
options and a recommendation, and the checklist finding is marked
NEEDS-DECISION (or DONE-NEEDS-DEVICE-TEST with the residual noted here).

## CQ-A-01 — panic=abort kept deliberately (documented at Cargo.toml)

Cheap parts done: panic hook first in nativeStart, poison-tolerant log
lock, hook recovers poison. **Not done (decision):** unwind profile +
`catch_unwind` wrapper at every JNI entry (grows the .so, must clear
pending Java exceptions per entry — CQ-A-08 touches this area).
Recommendation: keep abort while the JNI panic surface stays audited
near-zero (documented at `Cargo.toml` `[profile.release]`); revisit if a
JNI-entry panic is ever observed in the field.

## SEC-W-01 residual — split elevated IPC from the HTTP API

- **Done anyway:** the token is no longer disclosed over HTTP (boot-header
  gate on all platforms) and the GUI no longer publishes it to disk, so the
  "any local process takes over the elevated instance" path is closed.
- **Not done (large design change):** splitting a small privileged helper
  with its own IPC so the elevated process never listens on the HTTP API at
  all. Options: (A) keep single elevated process (current, smaller);
  (B) privileged helper + unprivileged UI/API (recommended long-term,
  L effort, touches installer/elevation flow). Recommendation: **B as a
  separate project** once device testing of the boot gate passes; the
  residual risk after the boot gate is a same-user process that already
  holds the token via memory/debug access, which B does not fully solve
  either (the helper would still need an authenticated channel).
