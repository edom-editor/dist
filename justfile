# Run inside edom's dev shell: `nix develop ../edom -c just <recipe>`, with edom
# checked out beside this repository.
default: test

test:
    cargo nextest run --no-fail-fast

# With a configuration loaded: an init directory, ~/.edom unless named.
test-owner config=(env_var("HOME") + "/.edom"):
    EDOM_OWNER_CONFIG={{config}} cargo nextest run --no-fail-fast

lint:
    cargo clippy --all-targets -- -D warnings

fmt-check:
    cargo fmt -- --check
