---
paths:
  - "**/*test*"
  - "**/tests/**"
  - "fixtures/**"
---

# Test rules

- Prefer deterministic generated fixtures.
- Never run destructive tests outside temp directories.
- Mock AI provider for normal tests.
- Mark Windows-only tests clearly.
- For bug fixes, add a regression test that fails before the fix when feasible.
