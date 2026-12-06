# Smooth scrolling at the screen's refresh rate

Status: draft · Scope: macOS trackpad scrolling on a high-refresh display · Base: `e9c2393`

## Why

On this machine (M3 Max, ProMotion panel reporting 24–120 Hz, app on the default
OpenGL renderer) scrolling moves in **~60 steps a second with occasional 30 Hz
hitches**, even though the app can paint at 120:

| Test | Result |
| --- | --- |
| One synthetic trackpad move per frame, maximized Home, animated background + glass on | 118–120 fps, longest frame 14 ms |
| Real trackpad scroll (two swipes and a fast flick) | 133 frames / 2.53 s = **52.6 fps**; gaps 14–22 ms, twelve of 34–37 ms |
| Same scroll, events per frame | 122 of 133 frames carried **exactly one** wheel event |

So the app is not slow: it draws **one frame per macOS scroll event**, and those
events arrive ~50–60 times a second. Two things make that so:

1. `src/ui/wheel.rs` deliberately passes macOS point deltas through untouched
   (`kinetic: false`, the `MouseWheelUnit::Point if !self.kinetic` arm) and
   relies on the OS's own momentum. The OS's momentum is delivered at ~60 Hz
   here, so the page moves at ~60 Hz.
2. egui applies trackpad events immediately: a gesture with a `Start` phase is
   `InTouch`, which skips the frame-spreading smoothing that wheel notches get,
   and `ScrollArea` consumes the whole delta in the frame the event lands. No
   frame is requested between events, so nothing moves in between.

A browser feels 120 because its compositor owns the scroll offset and animates
it to the display's cadence, independently of how often input arrives.
Electron's YouTube Music gets that from Chromium. This app has the headroom to
do the same.

Two secondary caps keep everything *else* at 60 on a 120 Hz panel (not the
cause of the scroll cadence, but worth fixing in the same area):

- `frame_pace` (`src/ui/mod.rs:2622`) sleeps any frame with no input event until
  16 ms after the previous one.
- `src/fullscreen.rs:39` only reports the refresh rate on Windows, so
  `src/ui/pace.rs` can't pace at 120 and animation requests use fixed 16/33/66 ms.

## Goals

- While a trackpad gesture or its momentum is running, the page moves on **every
  frame** the display shows, not one frame per OS event.
- No lost distance: over a gesture, the page scrolls exactly what the OS deltas
  say, including the delta carried by `Start` events (egui drops those).
- No perceptible added latency: the first event of a gesture moves almost all of
  its distance in that same frame.
- Windows, Linux/Wayland, mouse wheels, high-resolution wheels, Ctrl+wheel zoom,
  Shift-horizontal scrolling, the seek wheel and middle-click autoscroll keep
  today's behavior.

## Non-goals

- A compositor thread, or scrolling off the UI thread. The UI thread still does
  the work; this only makes it draw every refresh while a scroll is in flight.
- Changing deliberate animation cadences (the 15/30 fps background, now-playing
  transitions). Those are separate decisions.
- Predicting scroll deltas ahead of the input.

## Design

### 1. A short glide for macOS touch input (`src/ui/wheel.rs`)

`Glide` already has exactly this machinery for wheel notches (`pending`, `tau`,
a per-frame share, `filter()` returning whether another frame is needed) and for
Wayland/Windows touchpads (`kinetic`). macOS is the one place that opts out.
Give it a third, small mode: **touch**, for `MouseWheelUnit::Point` events when
`!self.kinetic` (macOS).

State, next to `pending`:

```rust
/// A trackpad's (or its momentum's) points still to scroll, and the source and
/// modifiers to hand them out with.
touch: Vec2,
touch_mods: Modifiers,
touch_source: MouseWheelSource,
/// The gesture's End, held back until `touch` is spent: egui drops a frame's moves
/// when an End is among them.
touch_end: bool,
```

Constant:

```rust
/// How fast a trackpad's points reach the page, in seconds: the share per frame is
/// 1 - e^(-dt/tau). Short enough to keep the page under the fingers.
const TOUCH_GLIDE: f32 = 0.018;
```

In `filter`, replace

```rust
MouseWheelUnit::Point if !self.kinetic => {
    events.push(e);
    continue;
}
```

with an accumulator:

- `Start`: set `touch_end = false`, add the delta to `touch`, remember
  `modifiers`/`source`, forward the `Start` with `delta: Vec2::ZERO` (egui
  ignores a Start's delta, and it needs the Start to keep the gesture `InTouch`).
- `Move`: add the delta to `touch`, remember modifiers/source, forward nothing.
- `End`: set `touch_end = true`; forward nothing yet.
- `Cancel`: clear `touch`, `touch_end = false`, forward the event as before.

After the event loop, next to the wheel glide's step:

```rust
if self.touch.length() >= 0.5 {
    let dt = gap.clamp(0.001, 0.05);          // real time, not predicted_dt
    let step = self.touch * (1.0 - (-dt / TOUCH_GLIDE).exp());
    self.touch -= step;
    // Under 8 points a chunk: egui smooths anything bigger like a wheel notch,
    // which would add its own ~0.1 s of lag on top of this glide.
    let n = ((step.x.abs() + step.y.abs()) / 7.5).ceil();
    for _ in 0..n as usize {
        events.push(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: step / n,
            phase: TouchPhase::Move,
            modifiers: self.touch_mods,
            source: self.touch_source,
        });
    }
    going = true;
}
```

and, after every move of the frame (including the wheel's `at_once` and both
glide steps), if `touch_end` and `touch` is spent, forward one
`phase: End` event and clear the flag. Never put an End in the same frame as a
step: egui clears `smooth_wheel_delta` and `unprocessed_wheel_delta` on End, so a
step in that frame would be lost.

Return `true` while `touch` is above the threshold, so `raw_input_hook` keeps
calling `ctx.request_repaint()` until the glide settles (~30 ms for a 60 Hz
event stream).

Notes:

- Use the real frame gap (`gap`, already computed at the top), not
  `predicted_dt`: the wheel glide's "predicted frame" behavior would make the
  glide finish twice as fast at 120 Hz.
- After an idle period `gap` is clamped to 0.15 s, so the first step is ~100% of
  the delta: the page still starts under the fingers with no lag.
- A high-res mouse wheel on macOS sends point events with no Start/End. Those now
  glide too (smoothly, in wall time) instead of jumping. They are not `InTouch`,
  so the sub-8-point chunking above is what keeps egui from double-smoothing
  them.
- `stop_coast()` (fingers on the pad, a click, a key press) must also clear
  `touch` and, if a gesture was in flight, arrange the held End so egui doesn't
  stay `InTouch` for its 1 s timeout. `stop()` (a page change, autoscroll taking
  the wheel) does the same.
- A new `Start` while a held End is pending is a new (momentum) segment of the
  same gesture: clear `touch_end` and keep gliding; do not forward the stale End.
- Update the module comment at the top of the file: macOS no longer "passes
  untouched"; it gets the short glide, while Linux/Windows keep the kinetic
  coast.

### 2. Pace and animate at the screen's rate (`src/fullscreen.rs`, `src/ui/pace.rs`, `src/ui/mod.rs`)

Independent of the glide, but the same story on a 120 Hz panel:

1. **Refresh rate on macOS.** Extend `fullscreen::refresh_rate()` (today Windows
   only) to return `NSScreen.maximumFramesPerSecond` for the screen the window is
   on. Store the window's `NSView`/screen at startup the way the Windows path
   stores its HWND (`main.rs` already gets `ns_view` via raw-window-handle), and
   fall back to the main screen. `pace` rechecks once a second, so moving the
   window to another display follows it.
2. **`frame_pace`'s 16 ms.** Make the floor `1/refresh` (fallback 16 ms), and
   skip it while a scroll is in flight: pass `full_rate || wheel.busy() ||
   ctx.input(|i| i.is_scrolling())` from `raw_input_hook`. This also keeps the
   vsync-forced-off case from spinning: add a `Glide::self_driven()` (a frame
   whose only wheel events were generated here) and treat it like an animation
   frame, not like real input, so the frame floor still applies to it.
3. **"Full rate" requests.** Audit the `Duration::from_millis(16)` requests and
   change only those that mean *the screen's rate* to `pace::repaint_after(ctx,
   refresh)`: the synced-lyrics `full_rate_frame` path
   (`src/ui/nowplaying.rs:2239`), the equalizer bars, the karaoke sweep. Leave
   the deliberate 33/66 ms cadences (now-playing transitions, background drift)
   alone.

Do (1) and (2) as their own change; (3) can follow once the list is agreed.

## Implementation steps

- [ ] **1. Glide state.** Add `touch`, `touch_mods`, `touch_source`, `touch_end`
      and `TOUCH_GLIDE` to `Glide`, initialize in `Default`.
- [ ] **2. Event accumulation.** Replace the macOS `Point` pass-through arm with
      the Start/Move/End/Cancel handling above (including Start deltas and the
      held End).
- [ ] **3. Per-frame hand-out.** Emit one step per frame below 8 points a chunk,
      after the wheel glide's step; forward the held End only in a frame with no
      step; return `true` while anything is left.
- [ ] **4. Stops and transitions.** Clear the touch state in `stop()` and
      `stop_coast()`; clear `touch_end` on a new `Start`; forward the End before
      going quiet.
- [ ] **5. Tests** (below) in `src/ui/wheel.rs`; update the existing macOS cases
      that assume pass-through (`without_smoothing_a_notch_scrolls_its_whole_way_at_once`
      sends an End in the notch's frame).
- [ ] **6. Dev hook for measuring.** Extend `YTM_SCRIPT` with a `p:n` step (a
      trackpad gesture: `Start`, six `Move`s ~16.7 ms apart, `End`, `source:
      Trackpad`), or add `YTM_WHEEL_HZ` like the temporary probe used for the
      diagnosis. This makes a 60 Hz event stream reproducible without a trackpad.
- [ ] **7. Manual check** on this Mac (procedure below) and on a 60 Hz display or
      a 60 Hz-locked run (`YTM_FPS=60`).
- [ ] **8. Refresh rate + `frame_pace`** as a second change (steps 1–4 are the
      first), with the `YTM_FPS_LOG` rate checked both ways.

## Tests

Unit (`src/ui/wheel.rs`, using the existing `egui_scroll` helper so the numbers
are what egui actually scrolls):

1. **One event, two frames.** A macOS `Move` of 20 px, then an empty frame at
   +8.3 ms: each frame scrolls a share of it (roughly half and half), and the sum
   is 20 px.
2. **No lost distance.** A `Start` with a delta, five `Move`s and a momentum
   `Start` with a delta: the sum of everything the page scrolls equals the sum of
   the input deltas (±0.5 px). Today the Start deltas are dropped.
3. **The End waits.** After the last Move, the End is not in that frame's output;
   it comes in the frame that spends the rest, and `is_scrolling()` ends then.
4. **A new Start reopens the gesture.** End pending, then a momentum `Start`: no
   End is forwarded and the glide continues.
5. **Cancel drops it.** A `Cancel` clears the pending distance and is forwarded.
6. **A click stops it.** A press mid-glide stops the motion and ends egui's touch
   state.
7. **Steps stay under egui's threshold.** Every emitted delta is < 8 points, so a
   high-res wheel's glide isn't smoothed again.
8. **No double counting.** A gesture that begins while a wheel-notch glide is
   running scrolls both distances exactly once.
9. **Regression: kinetics untouched.** The existing touchpad tests (`kinetic:
   true`) pass unchanged.

Manual:

```sh
YTM_FPS_LOG=1 cargo run --release        # or the installed app with YTM_FPS_LOG=1
```

Scroll up and down for ~10 s, including a fast flick. In `ytm-rs.log`:

- Before: `fps 46–53`, frame gaps 14–22 ms with 34–37 ms outliers.
- After: `fps ≈ 118–120` while scrolling; no 33 ms gaps except when the gesture
  itself pauses. The distance covered per gesture matches the OS deltas.
- Check the top and bottom of a page (rubber band), a horizontal shelf, Shift+
  scroll, Ctrl+wheel zoom, the seek wheel, middle-click autoscroll, and a Linux
  Wayland build if available.
- On a 60 Hz panel or `YTM_FPS=60`: motion is unchanged from today (one step per
  frame), with no extra lag beyond the ~18 ms glide tail.

## Acceptance criteria

- A trackpad scroll on a 120 Hz panel moves the page on ~120 frames a second.
- Total scrolled distance equals the OS's deltas, including Start deltas.
- The first event of a gesture scrolls at least ~90% of its distance in that
  frame after idle.
- `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`
  pass; the app was run and the above tried.
- No change to mouse-wheel notches, high-res wheels, Wayland/Windows touchpads,
  zoom, seek-wheel, autoscroll, or horizontal scrolling.

## Risks and mitigations

| Risk | Mitigation |
| --- | --- |
| Visible lag behind the fingers | `TOUCH_GLIDE` ≈ 18 ms (1–2 frames at 120 Hz); first step is ~100% after idle; measure the first frame's share in a test. |
| Double smoothing by egui | Emit < 8-point chunks; the InTouch path applies them directly. |
| A lost frame's scroll when an End and a step share a frame | Hold the End; forward it only in a frame with no step. |
| egui stays `InTouch` (tooltips hidden) after the fingers lift | Forward the End as soon as the pending distance is spent; `stop()`/`stop_coast()` also flush it. |
| Overscroll/rubber-band feel changes | Small steps apply the same total; test at the top/bottom of a page; keep `ScrollStyle::kinetic.rubber_band` as is. |
| vsync forced off: the glide's generated events defeat `frame_pace` | `Glide::self_driven()` marks frames the app drove itself and lets the frame floor apply (step 8). |
| A high-refresh panel makes other animations busy | Only change requests that mean "the screen's rate"; keep deliberate 30/15 fps cadences. |

## PR split

Per `CONTRIBUTING.md`, one change per pull request, and one open at a time:

1. **`Scrolling: macOS trackpad moves reach the page every frame`** — steps 1–7,
   with the new tests. `Fixes`/`Refs` the scroll-smoothness issue.
2. **`Frame pacing: play at the screen's refresh rate on macOS`** — step 8.

## Open questions

- Is `TOUCH_GLIDE = 18 ms` the right feel, or should it be one refresh
  (`8.3 ms` at 120 Hz, `16.7 ms` at 60 Hz)? Tune against a real flick.
- Should the glide apply to non-macOS `InTouch` events too, where the OS also
  delivers at a lower rate? Keep it macOS-only for now; the kinetic path already
  covers the others.
- Should the held End also be flushed when the window loses focus mid-gesture
  (the OS may not send the End)? Yes if it's cheap: flush on
  `WindowFocused(false)`.

## References

- `src/ui/wheel.rs` — `Glide`, the wheel/coast glide, `filter`, the macOS
  pass-through arm, tests.
- `src/ui/pace.rs` — `frame`, `repaint_after`; `src/fullscreen.rs:39` —
  `refresh_rate`.
- `src/ui/mod.rs:2411` — where `wheel.filter` runs (before `frame_pace` and
  before egui sees the events); `src/ui/mod.rs:2622` — `frame_pace`.
- `src/ui/nowplaying.rs:2239` — the "as fast as the screen shows them" comments.
- egui 0.37 `input_state/wheel_state.rs` (`is_smooth`, `after_events`) and
  `containers/scroll_area.rs` (wheel handling, rubber band).
