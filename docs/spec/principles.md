# Principles

What the project optimises for, when two good things pull apart.

| Id | Principle | Not |
|---|---|---|
| **P-1** | **Swappable adapter over direct game coupling.** Isolate every GTA VI build offset, signature, and native call behind `GameBackend` so PC release migration is a single-crate swap. | Mixing RP gameplay logic with game memory hooks. |
| **P-2** | **Headless-first testability.** Every server, client, and NUI flow must be testable end-to-end with `sixm-adapter-mock` without launching GTA VI. | Requiring manual in-game launches to verify RP logic. |
