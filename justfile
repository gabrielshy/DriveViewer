# DriveViewer tasks. Install just with `cargo install just` or `winget install Casey.Just`.

default: test

test:
    cargo test --workspace

run:
    cargo run -p dv-app

snap:
    cargo run -p dv-app -- --snap docs/snapshots/library.png --scene fixture --size 1440x900 --theme dark

tree:
    cargo run -p dv-app -- --tree target/library-tree.json --scene fixture --size 1440x900

drives:
    cargo run -p dv-drives --example list

clippy:
    cargo clippy --workspace --all-targets -- -D warnings
