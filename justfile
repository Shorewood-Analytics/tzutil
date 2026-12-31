default:
    @just --list

build:
    cargo build --release --locked

test:
    cargo test --locked

lint:
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings

package:
    cargo package --locked

install:
    cargo install --locked --path .
