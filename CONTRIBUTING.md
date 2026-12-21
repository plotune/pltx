# Contributing

Issues and pull requests are welcome. Please keep changes small and focused, and include a test for any change in
behaviour.

## Developer Certificate of Origin

Every commit must be signed off to certify the [Developer Certificate of Origin](https://developercertificate.org/):
you wrote the change, or have the right to submit it under the project's license (Apache-2.0). Sign off with
`git commit -s`, which adds a line like this to the commit message:

```
Signed-off-by: Your Name <you@example.com>
```

Pull requests with unsigned commits cannot be merged.

## Format changes

Revision 3 of the format is frozen. A change that would make existing files unreadable, or change what a field means,
needs a new revision and a discussion in an issue first. Clarifications of FORMAT.md that do not change any file are
fine as pull requests.

## Checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --features cli -- -D warnings
cargo test && cargo test --features cli
make -C c test
```

Python: build the package with `maturin build` in `python/`, install the wheel and run `pytest python/tests`.
When dependencies change, run `python third_party.py` in `python/` to refresh `THIRD_PARTY_NOTICES.txt`, which ships
in the wheels.

Test data must be synthetic. Never add a real recording to the repository.
