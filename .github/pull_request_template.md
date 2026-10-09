<!-- Title: NN: <what>, matching the branch name. -->

## What it does

<!-- What changes, and what it replaces. Link issues with "Fixes #N". -->

## Decisions

<!-- Choices a reviewer might question, and why they were made. -->

## Tests

<!-- Which checks ran, and on which operating systems. -->

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo test --workspace --locked`
- [ ] `cd frontend && npm run lint && npm run build` (if the dashboard changed)

## Not verified

<!-- Anything you could not run, so nobody assumes it was. -->
