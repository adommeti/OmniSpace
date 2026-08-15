---
paths:
  - "src/**/*.ts"
  - "src/**/*.tsx"
  - "src/**/*.css"
---

# Frontend rules

- Treat backend scan/query data as remote data even though it is local IPC.
- Use typed Tauri API wrappers.
- Never keep all scan nodes/files in Zustand/Context.
- Use query paging/virtualization.
- Build loading/error/empty/partial states with the feature.
- Use semantic design tokens.
- Keyboard and screen-reader behavior is part of acceptance.
- Test at 1024px width before declaring a layout done.
- Destructive actions must use shared confirmation components.
