# Work items

Documents under this directory describe proposed or ongoing work. Documents
outside `docs/work-items/` are authoritative descriptions of the repository's
current state.

## Organization

- [`architecture/`](architecture): open investigation work, including the
  repository analysis backlog.
- [`testing/`](testing): active design, coverage, and implementation plans for
  the client regression suite. The suite itself has not been implemented.
- [`archive/`](archive): completed work-item documents retained for history
  and implementation evidence, plus explicitly historical guides. Archived
  plans/guides are not a substitute for authoritative architecture documents.

## Completion and archival

A work item is complete only when its defined deliverable and validation are
complete and any resulting current-state changes have been applied to the
appropriate authoritative documents outside this tree. Update relevant
navigation and coverage links, record unresolved evidence accurately, and then
move the completed work-item document under `archive/`, preserving its subject
subfolder.

The archive contains the completed T01-T10 detailed handoffs, the T01-T11
planning-task index, and a historical Pi installation guide. The proposed test
environment, fixtures, and regression cases remain unimplemented; active suite
strategy and execution planning stay in [`testing/`](testing).
