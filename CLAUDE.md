# Rusting

@README.md
@docs/architecture.md

## Before calling work done
```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Rules
- Respect the crate dependency graph in `docs/architecture.md`. Core crates never touch egui, winit, or wgpu.
- Every document change is an undoable command in `crates/editor`.
- A design choice that is hard to undo gets an ADR in `docs/decisions/` (`ADR-NNN-slug.md`). Only ADR markdown lives there.
- Parallel feature sessions follow `docs/agents.md`.
- When you add a user-visible feature, add or extend one line in the README feature list, linking its page on rusting-animation.org/docs. The full description belongs on the website, not in the README.
