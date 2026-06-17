# Contributing to wisp

Thanks for your interest in wisp. This page covers the workflow; the details
live in the contributor docs.

## Where the docs are

Contributor documentation is under [`docs/dev/`](docs/dev/index.md):

- [Setup](docs/dev/setup.md) — toolchain, dependencies, and building.
- [Testing](docs/dev/testing.md) — running and extending the tests.
- [Project Layout](docs/dev/project-layout.md) — where code lives.
- [Documentation Governance](docs/dev/documentation/index.md) — how to write
  docs.

## Build and test expectations

Before opening a patch, make sure the workspace builds and the tests pass:

```bash
cargo build
cargo test
```

See [Setup](docs/dev/setup.md) for building the required flux libraries first.

## Commits and pull requests

- Keep each commit focused; write imperative, descriptive commit messages.
- Describe what changed and why in the pull request, and how you verified it.
- A pull request that touches code with a corresponding documentation surface
  must state whether documentation was updated or why it was not. See the
  [Update Checklist](docs/dev/documentation/update-checklist.md).

## Documentation changes

Before adding or changing documentation, read
[Documentation Governance](docs/dev/documentation/index.md): it routes content
to the right directory and sets the writing style. The governance directory
itself is policy — propose changes for a human to apply rather than editing it
directly.

## Architectural decisions

Record durable technical decisions as ADRs under
[`docs/adr/`](docs/adr/index.md), following the
[ADR Workflow](docs/dev/documentation/adr-workflow.md).

## Security

Report suspected vulnerabilities privately; see [SECURITY.md](SECURITY.md).
Do not open public issues for security problems.
