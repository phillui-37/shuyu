# Shuyu project decisions

Follow `~/.agents/AGENTS.md` and its selected topics. Use `~/.codex/RTK.md` for the client output contract.

Keep this project's user/assistant conversation text and decisions local in `.reader-history/`, excluded from Git. Use the current thread's visible messages and preserve their wording and order. Keep source session and message references. Store subsequent sessions separately and extend the current session record when new messages arrive. Exclude internal reasoning, tool payloads and credentials. Review the local decision index before revising an accepted feature.

Before changing a reviewed artifact, preserve its exact prior bytes. Link the requirement, proposal or approval to its source message, artifact version and SHA-256. Keep earlier decisions and mark superseded ones. Record checks separately from user approval. The local index includes instructions for comparing and restoring snapshots.
