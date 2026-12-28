# Review loop log

Rigour Medium, cap 3. Base `origin/workhorse/r10` at merge base `cd45f8da0`. Diff (lockfiles, plan and test cases left out) is in the card's work directory, `review/diff.patch`.

No custom reviewer prompts and no suppressions in `.github/review-hero/` on the base. The branch changes `AGENTS.md` only to describe the connection log's database and its migration command, addressed to whoever works on the repo and saying nothing to a reviewer. No `.mcp.json`; `.claude/` holds only a `.gitignore`.

No subagent type here is read-only (every one has Bash), so every lens ran in the orchestrator, one pass over the product code with each lens in mind.

## Round 1

Lenses: bugs and correctness, security, performance, design, accessibility (web console), repository conventions.

Read in full: grove `service.rs`, `service/compression.rs`, `node/services.rs`, `node/services/traffic.rs`, `node/services/icmp.rs`; mesh `link.rs`, `link/tcp.rs`, `link/udp.rs`, `link/packet.rs`, `process/services.rs`, `connections.rs`, `connections/file.rs`, `targets.rs`; core `runtime/mesh/exposing.rs`, `runtime/mesh/targets.rs`, `runtime/backups/connections.rs`, the diffs of `runtime/mesh.rs`, `site_services*.rs`, `oi/handler/services.rs`, `backups/run.rs`, `backups/staging.rs`; linux `mesh_link.rs` and the isolation and translation rules; ctl `mesh/connections.rs`; web `ExposeDialog.tsx`, `MeshConnections.tsx`, `useConnections.ts`, `lib/connections.ts`.

Tried and found holding: wire decoding of requests, answers, offers and datagrams against malformed input; decompression bounds; fragment reassembly (overlap, gaps, size cap); UDP checksum; nftables rules for spoofed mesh sources and mesh destinations; CSV formula guarding in both exports; paging order of the log; log entries across a failure to write; access changes closing open connections; link refusal tracking; the endpoint rules for mesh literals; console form labels, legend and table naming.

Findings (none critical):

- suggestion: grove spawns a task per oversized UDP packet with no bound (e5609497)
- suggestion: a TCP connection to a target is refused when its random source port is held (4554b9a5)
- nit: written log entries counted as left out (35a88490)
- nit: 64 KiB allocation per packet from an outside UDP target (e1ddfacd)

Clean by Medium's rule (no critical). Fixing all four, then the checkpoint.

Fixed, each with a test that failed first where it was a defect: e8e916483 (at most 64 large packets in flight per connection), b3915f71b (a taken port is drawn again, up to 16 times), 69d77b010 (written entries let go first, uncounted), 948fb143f (one receive buffer per outside socket). Each fix read again by the orchestrator.

Checkpoint: workspace clippy, fmt, spec style and citations pass; grove and seedling-mesh tests pass.

Done: round 1 clean by Medium's rule, every lens clean, checkpoint green, nothing open.
