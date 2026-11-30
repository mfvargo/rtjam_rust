# Agent instructions

Before repository work, start at [the RTJam agent router](docs/agent-start-here.md).
Use its task table to load only the relevant architecture spec and source
owners; follow cross-area links only when the change crosses those boundaries.
For the repository-specialized custom agent, use
[.github/agents/rusty.agent.md](.github/agents/rusty.agent.md).

- Treat current source as behavioral authority. The router and specs identify
  evidence limits; distinguish implemented behavior from proposals and
  unverified platform/runtime claims.
- Preserve unrelated worktree changes. Read the relevant callers, tests, and
  contracts before editing; make a focused change and run the smallest
  applicable validation.
- For active work-item status and constraints, open the specific linked task.
  Do not load large test-suite/controller plans unless working on those tasks.
- The nation2 API/UI is a separate repository. Do not infer its implementation
  from this tree; verify cross-repository contracts against a pinned revision.
