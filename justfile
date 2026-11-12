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

# Project screen and stars on the real drive (F:, the 4TB SanDisk): opens Dance Night, stars two
# RAW files, checks they lead the picks and the Starred screen after a restart, then unstars them.
# About five minutes. Exits 2 when F: is not attached.
accept-project:
    powershell -ExecutionPolicy Bypass -File tests/acceptance/project-stars.ps1

# Storage screen on the real drive (F:): overlap rows, Reclaim, Compare, tier-2 hashing time.
# Exits 2 when F: is not attached.
accept-storage:
    powershell -ExecutionPolicy Bypass -File tests/acceptance/storage.ps1

# The same flow on a generated stand-in drive (subst to Q..Z); cleans up after itself.
accept-storage-standin:
    powershell -ExecutionPolicy Bypass -File tests/acceptance/storage.ps1 -StandIn

# Drag a file out of the dragout example into an Explorer window on a fresh temp folder, driving
# the real mouse with SendInput for about 3 s (hands off the mouse). Passes when the file is
# copied and the source is still there.
accept-dragout:
    powershell -ExecutionPolicy Bypass -File tests/acceptance/dragout.ps1

# The same checks on a generated stand-in drive (12 JPEGs in a temp folder, subst to Q..Z).
# About four minutes; removes the subst, the folder and the test stars when done.
accept-project-standin:
    powershell -ExecutionPolicy Bypass -File tests/acceptance/project-stars.ps1 -StandIn
