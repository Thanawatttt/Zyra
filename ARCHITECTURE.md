# Architecture

## Runtime

The terminal thread owns input and rendering. One worker owns the selected session, SQLite connection, provider clients, language-server clients, and workspace. Channels carry user actions, approval decisions, status, and batched streaming deltas. Cancellation uses a shared atomic flag checked by network waits, retry timers, search, and process supervision. Read-only batches use scoped workers and return results in request order.

Ratatui keeps front and back buffers and emits terminal differences. The conversation widget renders recent visible content and scrollback, with a bounded in-memory view. The complete conversation stays in SQLite. The input editor tracks UTF-8 positions and moves by grapheme cluster.

## Providers and recovery

Provider adapters translate canonical messages into Chat Completions, Responses, or Messages requests. SSE parsing has body and frame bounds. Only a completed message with validated JSON arguments enters the tool dispatcher. Interrupted previews can be discarded and retried. Temporary HTTP failures use bounded retries and optional profile fallback.

The ledger records a tool claim before dispatch, then records its result before appending the corresponding tool message. A replay with an identical side-effect fingerprint returns the stored result. An unfinished claim has an unknown outcome and needs reconciliation. Session recovery supplies missing tool result messages from the ledger or records the interruption without dispatching again.

## Workspace and editing

The workspace traverses files natively and filters paths with ignore rules, workspace boundaries, size limits, and link checks. Reads return a complete file revision and numbered short BLAKE3 hashes. An edit validates the full revision and every anchor against a single snapshot, then applies ordered byte-range replacements. AST and LSP changes converge on the same filesystem transaction path.

SQLite stores content-addressed before and after snapshots, plus a journal entry written before the first filesystem update. A process-level lock serializes Zyra writers per workspace. Individual replacements use temporary files in the destination directory. Multi-file writes can be observed midway through a transaction. Rollback checks current bytes against the journal and refuses to overwrite divergent content. Path and revision revalidation reduce races with ordinary external writers. Native workspace checks are a permission boundary for built-in tools and do not provide OS sandboxing for child processes or guarantee safety against hostile concurrent filesystem mutations.

## Context and execution

The context builder reserves output and schema capacity, keeps tool exchanges paired, produces a deterministic digest of older turns, and folds tool output into compact metadata when necessary. Archived messages remain available for search and export. Token estimation is approximate when the provider omits usage.

Process execution uses explicit argument arrays and a small inherited environment. Output pipes drain concurrently into bounded captures. Unix uses process groups and Windows uses Job Objects. Compression strips escape sequences, reduces repetitive progress, and prioritizes diagnostic lines. Captures have a fixed ceiling, with omissions reported in tool results.

