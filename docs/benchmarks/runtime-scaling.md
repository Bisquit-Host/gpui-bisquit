# Where the frame time goes

On an Apple M5 Pro, only 2 of the 74 existing scenarios exceeded 10× when
switching view retention on in `8fc6e6f0`. They were `scrollbar-drag-child-view`
and `media-animations`. The median ratio was 1.31×. These gains already
shipped in the baseline. The new library changes left the sum of mean
retired instructions across those 74 retained workloads within 0.1% of
baseline in one 200-frame run.

## Frame experiments

The table gives the median of three runs of mean main-thread CPU time per
frame. Each release run used retention, a 1440 × 900 headless window, 30
warmup frames and 200 measured frames. The runner excludes the update step
and uses cosmic-text. It does not measure GPU execution or presentation.

| Workload | Original | Optimized | Speedup |
|---|---:|---:|---:|
| Change one visible status in a 200-server list | 0.907 ms | 0.062 ms | 14.6× |
| Change one status anywhere in the same list | 0.921 ms | 0.029 ms | 31.7× |
| Resize a variable-height inbox with 100,000 messages | 1.618 ms | 0.304 ms | 5.3× |

**Server rows** compare two ways to build the same screen in the same
binary. The original renders all 200 servers in a scrolling div and notifies
the list. The [virtual version](../../crates/gpui_perf/src/scenarios/media.rs)
uses `uniform_list` and notifies the individual server entity. Both use the
same row contents. The virtual row matches the 43 px height the original
flex column resolves to at this window size.

The visible runs cycle through the first 20 rows. All 200 updates trigger a
draw, and allocations per frame fall from 4,860 to 234. When cycling through
all servers, 179 updates land offscreen. The runner forces a draw even on
these clean frames. The larger ratio depends on this update distribution.

**Inbox resize** compares the same [scenario](../../crates/gpui_perf/src/scenarios/list.rs)
against the original and modified library. Each width change used to rebuild
every row's placeholder. Sharing copy-on-write subtrees brings allocations
down from 10,330 to 1,257 per frame. Visible messages still reflow. Rows with
individual focus handles keep the per-item rebuild on a width change.

## Isolated operations

These are wall times from the [scale probe](../../crates/gpui_perf/examples/scale_probe.rs),
the median of three runs, each reporting the median of seven warmed batches.

| Operation | Original | Optimized | Speedup |
|---|---:|---:|---:|
| Reset a list of 100,000 unmeasured rows | 614 µs | 2.75 µs | 223× |
| Look up 1,024 byte positions in a 10,000-character Helvetica line | 852 µs | 14.1 µs | 60× |
| Lay out 10,000 characters in Arial Hebrew | 36.56 ms | 1.48 ms | 24.8× |
| Lay out 10,000 characters in Geeza Pro | 32.24 ms | 1.67 ms | 19.4× |

The text probe calls the native Apple text system directly on repeated
words. A cached line can skip shaping altogether. Short labels have much
less to gain. Rewinding from the last UTF-16 offset avoids scanning the
prefix for every right-to-left glyph. For byte-position lookups the run
already records its index order, so ascending runs can use binary search
and unordered runs retain the original scan.

## Reproduce

Run the server comparison in one checkout. For library comparisons use
the same benchmark sources with both the baseline and changed libraries.

```sh
cargo run --release -p gpui_perf -- --headless --retention on --frames 200 \
  --scenario media-icon-rows --scenario list-variable-resize --verify
cargo run --release -p gpui_perf --example scale_probe
```

The headless verifier compares retention on and off within each scenario.
The runner test `virtual_server_rows_paint_the_same_status_updates` separately
compares the two implementations with identical input.
