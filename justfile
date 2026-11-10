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

# Cold start against the real drive: wipes the local cache first. Prints the picks-tier timing.
cold:
    powershell -Command "Remove-Item -Recurse -Force \"$env:LOCALAPPDATA\DriveViewer\" -ErrorAction SilentlyContinue"
    powershell -Command "$env:DV_TIMING='1'; cargo run -p dv-app"

# Warm start: cache intact.
warm:
    powershell -Command "$env:DV_TIMING='1'; cargo run -p dv-app"

# Scripted arrival and removal with a `subst` drive (needs Windows; about 40 s).
accept:
    powershell -ExecutionPolicy Bypass -File tests/acceptance/subst-arrival.ps1
