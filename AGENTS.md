# Agent and Contributor Instructions

Instructions for anyone — human or AI assistant — changing this repository.

## Documentation

Before writing, modifying, or archiving any documentation, read and follow
[Documentation Governance](docs/dev/documentation/index.md). It routes content
to the right directory, sets the writing style, and lists which docs must
change when code changes.

The `docs/dev/documentation/` directory is policy, not ordinary project
documentation. AI assistants may read it and suggest changes in chat, but must
not create, edit, move, or delete files inside it; a human maintainer applies
policy changes.

## Repository contracts

This repository's choices for the governance guide's optional contracts:

| Contract | Status in wisp |
|----------|----------------|
| Documentation language | American English |
| Documentation layout | Diátaxis under `docs/` |
| `README.md` | Present |
| `CHANGELOG.md` | Present; user-visible changes update the `Unreleased` section |
| `CONTRIBUTING.md` | Present; links to `docs/dev/` |
| `SECURITY.md` | Present |
| `LICENSE` | Present (GPL-3.0-or-later) |
| `CODE_OF_CONDUCT.md` | Not used |
| `docs/adr/` with `index.md` and `template.md` | Present; ADRs are registered in the index |
| `docs/reference/glossary.md` | Present; new canonical terms update it |
| `docs/reference/api.md` | Present; public API changes update it |
| `docs/tutorials/01-getting-started.md` | Present; setup changes update it with the README |

## Code

- flux bindings are not part of this repository; they live in the sibling
  `flux` checkout. See [How to Add a flux Binding](docs/how-to/add-a-flux-binding.md).
- Keep `wisp-core` free of any graphics dependency so the model stays
  headless and testable.
- Run `cargo build` and `cargo test` before submitting changes.
