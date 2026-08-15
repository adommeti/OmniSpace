---
paths:
  - "src-tauri/src/ai/**"
  - "src-tauri/src/operations/**"
  - "src-tauri/src/import_export/**"
  - "src-tauri/src/security/**"
  - "src/features/ai/**"
  - "src/features/operations/**"
---

# Security rules

- AI has no mutation tools.
- Treat filenames, paths, imported metadata, and model output as untrusted.
- Secrets remain backend-only.
- `.omniscan` extraction must prevent traversal/bombs.
- Revalidate target identity before destructive file operations.
- No permanent-delete fallback.
- No shell command construction.
