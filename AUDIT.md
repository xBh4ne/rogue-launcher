# Performance and quality audit

Date: 2026-11-30. Release build (`--release`), 1920×1080, Wayland/niri, GTK 4.22 /
Libadwaita 1.9. No external profilers were available (`perf` is blocked by
`perf_event_paranoid=2`; `valgrind`/`heaptrack`/`cargo-bloat` are not installed),
so every number comes from `/proc` sampling, the app's own startup log and
screenshot comparisons. The measurement method is repeatable with
`scripts/measure.sh`.

The changes are committed as `perf(idle): event-driven job channel, controller
input and clock`; the report and the measurement tooling follow in a docs
commit. No pull request, tag or release was created.

## Phase 0: baseline

| Scenario | CPU % | wakeups/s | RSS (start→end, KiB) | threads | startup |
| --- | --- | --- | --- | --- | --- |
| Big Picture, idle Home | 0.1 | **97.1** | 216508 → 216732 | 33 | 237 ms |
| Desktop, idle grid (static covers) | 0.1 | **63.9** | 147668 → 147784 | 29 | 58 ms |
| Desktop, first 10 s (animated covers, cold caches) | - | 234.5 | 1151404 → 161236 (transient peak) | 41 | 216 ms |

Other baseline numbers:

- Binary: **7,455,200 bytes** (7.1 MiB), thin LTO + `codegen-units = 1` + symbols stripped.
- Incremental release build (whole crate + LTO link): **33.6 s**.
- `cargo tree -d`: transitive duplicates only (`getrandom` 0.2/0.4, `hashbrown`
  0.14/0.17); not worth touching, no measurable gain.
- `unsafe`: 12 occurrences before this pass (process kill and FFI); no `static mut`.
- `cargo clippy -W pedantic -W nursery`: 1146 warnings, dominated by
  `cast_possible_truncation` (pixel/geometry math) and style lints; the standard
  `-D warnings` gate was and stays clean.
- Tests: 111 before this pass.

Where the 97 wakeups/s came from: a 16 ms timer polling the job channel (~62/s),
a 33 ms controller timer (~30/s) and a 450 ms "slow tick" (clock, content
generation, window width and status refresh, ~2.2/s). All three were periodic
work that ran even with nothing to do.

## Changes

### 1. Event-driven job channel (`jobs.rs`, `wakeup.rs`, `app.rs`)

Workers now write one byte to a self-pipe after sending a job; the main loop
watches the read end with a `GSource` (`g_io_add_watch_full`, wrapped in
`wakeup::Watch`) and drains the channel only when woken. A bounded batch (32
jobs) is handled per wakeup and a 1 ms one-shot continues if more work is
queued, so animations are not starved. If the pipe cannot be created, the old
16 ms timer is kept as a fallback.

### 2. Event-driven controller input (`gamepad.rs`, `bigpicture/mod.rs`)

The reader threads wake the main loop through their own self-pipe. The 33 ms
input timer is gone. Held-direction repeats now use a one-shot timer with the
same 380 ms + 105 ms cadence, armed only while a direction is held and cancelled
on release/deactivate.

### 3. Clock and slow maintenance (`bigpicture/mod.rs`, `app.rs`)

- The clock wakes exactly on the next minute boundary.
- A 15 s safety source replaces the 450 ms tick and covers the rare cases the
  events cannot: a resolution/monitor change with no window notification, a
  missed content generation and game status refreshes coming from outside the
  job channel.
- `Ui::rebuild` now notifies an active Big Picture directly instead of being
  polled for `content_generation`.

### 4. Tests and docs

- `wakeup.rs` has a unit test for the non-blocking wake/clear roundtrip;
  `jobs::Receiver::recv_timeout` keeps the existing session tests working with
  the new channel.
- `ARCHITECTURE.md` (modules, data flow, threads, focus model) and
  `scripts/measure.sh` (repeatable CPU/wakeup/RSS/startup sampler).

## Phase 4: after

| Scenario | CPU % | wakeups/s | RSS (KiB) | startup |
| --- | --- | --- | --- | --- |
| Big Picture, idle (10 s window right after start) | 0.0-0.1 | **1.9-4.0** (-96 %) | 216576 → 216780 | 241-245 ms |
| Big Picture, settled (40 s warm-up, 20 s window) | 0.0 | **0** | 216696 | - |
| Desktop, idle (10 s window right after start) | 0.0-0.1 | **1.7** (-97 %) | 146560 → 146396 | 59-60 ms |
| Desktop, settled (40 s warm-up, 20 s window) | 0.0 | **0** | 146868 | - |

The residual 1.7-4 wakeups/s in the first ten seconds are real work: cover
thumbnails, palette jobs and artwork fetches still in flight. Once the window
settles the process performs **no periodic main-loop work at all**.

- Loop test: 50 × open/close the search overlay → RSS 234772 → 234848 KiB
  (**+76 KiB**, no leak, widget count stable).
- Screenshot parity (baseline binary from `HEAD` built in a worktree vs the
  modified tree, same virtual-pad script, 1920×1080):
  - Home, Library, Detail, Settings: **90 differing pixels**, all inside the
    clock widget (`1749,72-1759,85`, the minute digit);
  - Search: **0 differing pixels**;
  - everything else pixel-identical.
- Input parity: navigation, search, detail, settings and 105 ms held-direction
  repeats verified with the virtual pad (`/dev/input/js*` FIFO harness).
- Binary: 7,471,656 bytes (+16 KB for the new module); startup unchanged
  (50-215 ms depending on the compositor's fullscreen round-trip).

## Evaluated and not changed

- **Fat LTO**: 7,068,288 bytes (-5.4 %) but 121.7 s incremental build vs 33.6 s
  (3.6×). Rejected: 0.4 MiB is not worth the developer/CI cost for a launcher
  whose binary is already 7 MiB; thin LTO is kept.
- **`panic = "abort"`**: would turn a panic in a GTK callback into a hard abort;
  not worth it without a measurable size win.
- **Animated-cover memory peak** (observed once at ~1.1 GB while the animation
  cache was cold): `decode_webp_stream` loads the whole animation through a
  `PixbufLoader` while up to eight covers decode concurrently. Fixing this needs
  a different WebP decode path (frame-by-frame pixels instead of a
  `PixbufAnimation`) or a much lower concurrency; it is a behaviour/timing
  trade-off, so it is reported here instead of changed silently. Subsequent runs
  are stable at ~154 MB (RSS) because the frame cache on disk is warm.
- **Desktop grid with animated covers** idles at ~35 % CPU: that is the visible
  animation loop, not wasted polling; changing it would change appearance.
- **Pedantic/nursery warnings**: cast lints in pixel math are intentional and
  numerous; fixing them wholesale would be an aesthetic refactor with no
  measurable benefit. The standard clippy gate stays at `-D warnings`.
- **Dependency duplicates / unused crates**: only transitive duplicates; no
  unused direct dependencies (all are referenced; `cargo-udeps` unavailable).

## How to repeat

```sh
cargo build --release -p rogue-launcher
./scripts/measure.sh bp-10s bp 10              # first 10 s after start
./scripts/measure.sh desktop-10s desktop 10   # desktop mode, real config
XDG_CONFIG_HOME=/tmp/cfg ./scripts/measure.sh static desktop 10  # static covers

# settled idle (no periodic work): launch, wait 40 s, then compare
# /proc/<pid>/status voluntary_ctxt_switches over 20 s
```

Virtual-pad harness used for screenshots and the leak loop (kept outside the
repository): a FIFO passed through `ROGUE_LAUNCHER_GAMEPAD_DEVICE` and a small writer
that emits 8-byte joystick packets (`time, value, type, number`), plus `grim`
for 1920×1080 captures. The five-screen script is Home → Library → Detail →
Search → Settings; screenshot diffs are computed with PIL and the clock region is
inspected separately.

Standard gates: `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace`, `cargo build --release --workspace`.
eeeee