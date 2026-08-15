---
paths:
  - "src-tauri/**/*.rs"
---

# Rust rules

- Keep Tauri commands thin.
- Keep platform-specific Windows code behind traits/adapters.
- No unbounded scan queues or task spawning.
- SQLite writes are batched/transactional.
- Preserve OS error context.
- Long operations must be cancellable.
- Avoid unsafe; isolate/document if unavoidable.
- Never interpolate paths into shell commands.
- No generic SQL/shell IPC.
- Tests must use temp/sandbox paths.
