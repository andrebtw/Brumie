# Plan 4.1: Phone skeleton — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The current map (Plan 1 rendering) running on the owner's Samsung Galaxy S23 at 120 Hz inside a bare Kotlin + Compose app, with a signed pack loaded from a file and its signature status shown.

**Architecture:** A new std crate `crates/host` takes over the viewer's memory-mapped pack loading so the viewer and the phone share it. A new `crates/ffi` (std, `cdylib`) exposes packs and a `MapView` to Kotlin through UniFFI, plus one hand-written JNI function that turns an Android `Surface` into a native window for wgpu. Kotlin owns the platform side: a `SurfaceView` with Compose on top, a render thread driven by `Choreographer`, gestures, the file picker. Core gains a camera pixel ratio and a small motion module (fling, animated zoom).

**Tech Stack:** Rust 2024 workspace (toolchain 1.99). New crates outside core: `uniffi` 0.33 (MPL-2.0), `jni` 0.22 and `ndk` 0.9 with `rwh_06` (MIT/Apache, Android only), `raw-window-handle` 0.6, `memmap2` (moves from viewer to host). Android: Gradle wrapper, Android Gradle Plugin, Kotlin, Jetpack Compose, JNA (Apache-2.0, needed by UniFFI's Kotlin bindings), `cargo-ndk`. No new core crate.

**Spec:** `docs/superpowers/specs/2026-12-25-plan-4-android-design.md` §7.1 (read it all; §4 anti-goals and §5 constraints apply), `CLAUDE.md`, and §2–4 of `docs/superpowers/specs/2026-12-19-v0.1-build-design.md`.

**Branch:** `plan-4-1-phone-skeleton` off master. Commit per task, never push or merge without the owner saying so.

## Global Constraints

- Every Rust and Kotlin source file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`; Gradle `.kts` files too.
- `brumie-core` stays `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, builds for `riscv32imafc-unknown-none-elf`. Core deps stay `ed25519-dalek`, `miniz_oxide`, `libm`, `sha2`.
- Every dependency GPLv3-compatible and F-Droid compatible. No `com.google.android.gms`, `com.google.firebase` or `com.google.android.play` artifact anywhere in the dependency graph. Repositories: Maven Central and Google's Maven only.
- The app has **no `INTERNET` permission** and no location permission in Plan 4.1.
- **Never log a coordinate**, camera center, or file content: no `Log.*`/`println!`/`eprintln!` with them, none in error strings crossing the FFI, none in panic messages. Logs may carry counts, durations, sizes and error kinds.
- Application ID and Kotlin root package: `org.brumie.app`. UniFFI Kotlin package: `org.brumie.ffi`. Native library name: `brumie_ffi`.
- `minSdk = 29`. Only ABI `arm64-v8a`.
- All UI text in Android string resources, English (`values/`) and French (`values-fr/`), exact copy from the table in Task 7. Font: Figtree (OFL 1.1) bundled in `res/font/` with its `OFL.txt`.
- Debug APKs trust the development key (id 0) through the `ffi` cargo feature `dev-key`; release APKs never enable it. `core::keys::TRUSTED_KEYS` is never changed.
- Machine: 15 GB RAM. `android/gradle.properties` caps `org.gradle.jvmargs=-Xmx3g` and `kotlin.daemon.jvmargs=-Xmx2g`. Run `free -g` before the first Gradle build of a task; stop and report if available memory is under 4 GB.
- End of every task: `cargo test --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`, `cargo build -p brumie-core --target riscv32imafc-unknown-none-elf` pass. From Task 1 on also `cd android && ./gradlew assembleDebug check` and `scripts/check-apk.sh android/app/build/outputs/apk/debug/app-debug.apk`. From Task 6 on also `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings`.
- Steps needing the phone (install, instrumented tests, owner check) need the S23 connected with USB debugging; if it isn't, stop and ask the owner to plug it in.

## Review Focus

1. **Surface torn down and rebuilt** (app to background and back, screen off/on, rotation): the map comes back at the same camera, no crash, the native window is released exactly once. → Task 8 instrumented test `map_survives_background_and_resume`, Rust test `detach_then_attach_keeps_camera`.
2. **Wrong file picked** (a PDF, a truncated pack, a tampered pack, an unknown key): a localized message naming the reason, the previously installed pack still loads. → Task 6 Rust tests `rejects_*`, Task 7 JVM test `failed_install_keeps_current`.
3. **Touch during a fling or zoom animation**: the motion stops at once and the finger takes over. → Task 5 `stop_cancels_motion`, Task 9 calls `stopMotion` on every first pointer down.
4. **Extreme pinch** (factor 0, negative, NaN, infinite, zooming past 20 or below 0): clamped, the map never goes blank or NaN. → Task 5 `zoom_by_rejects_bad_factors`, `zoom_clamps`.
5. **Long gap between frames** (app paused for minutes mid-fling, debugger stop): the next frame advances at most 100 ms of motion, no jump. → Task 5 `dt_is_clamped`; Task 9 `stats_reset_after_gap`.

---

### Task 1: Android toolchain and empty app

**Files:**
- Create: `android/settings.gradle.kts`, `android/build.gradle.kts`, `android/gradle.properties`, `android/gradle/libs.versions.toml`, `android/gradlew`, `android/gradlew.bat`, `android/gradle/wrapper/gradle-wrapper.{jar,properties}`, `android/.gitignore` (`build/`, `.gradle/`, `local.properties`)
- Create: `android/app/build.gradle.kts`, `android/app/src/main/AndroidManifest.xml`, `android/app/src/main/kotlin/org/brumie/app/MainActivity.kt`, `android/app/src/main/res/values/strings.xml`, `android/app/src/main/res/values-fr/strings.xml`, `android/app/src/main/res/font/figtree.ttf`, `android/licenses/Figtree-OFL.txt` (`res/font` only takes fonts)
- Create: `scripts/check-apk.sh`
- Modify: `rust-toolchain.toml` (add target `aarch64-linux-android`), `CLAUDE.md` (Commands)

**Interfaces:**
- Produces: Gradle project at `android/`, module `:app`, application ID `org.brumie.app`, `./gradlew assembleDebug` → `app/build/outputs/apk/debug/app-debug.apk`; Gradle task `checkNoProprietaryDeps` wired into `check`; `scripts/check-apk.sh <apk>`.

- [ ] **Step 1: Install the SDK under `~/Android/Sdk` (no root).** Download the Linux command-line tools zip from https://developer.android.com/studio#command-tools into the scratchpad, unzip to `~/Android/Sdk/cmdline-tools/latest/`. The owner accepts Google's SDK licenses themselves: ask them to run `! ~/Android/Sdk/cmdline-tools/latest/bin/sdkmanager --licenses`. Then `sdkmanager "platform-tools" "platforms;android-<latest stable>" "build-tools;<matching>" "ndk;<latest LTS>"`. Record the exact versions; they go in `libs.versions.toml` (`compileSdk`, `targetSdk` = latest stable platform; `ndkVersion`).
- [ ] **Step 2: Rust side.** Add `aarch64-linux-android` to `targets` in `rust-toolchain.toml`; `cargo install cargo-ndk --locked`. Check: `rustup target list --installed` lists it.
- [ ] **Step 3: Gradle wrapper.** Download the latest stable Gradle `-bin.zip` into the scratchpad, run its `gradle wrapper --gradle-version <ver>` in `android/`. Commit the wrapper jar (F-Droid verifies its checksum). Pin latest stable AGP, Kotlin (with the Compose compiler plugin) and Compose BOM in `libs.versions.toml`. `local.properties` holds `sdk.dir` and is gitignored.
- [ ] **Step 4: App module.** `namespace`/`applicationId` `org.brumie.app`, `minSdk 29`, `ndk { abiFilters += "arm64-v8a" }`, Compose enabled, JVM target 17. Manifest: one `MainActivity`, `android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden|uiMode|density"`, **no `<uses-permission>` at all**. `MainActivity` shows `stringResource(R.string.app_name)` in Figtree via a `MaterialTheme` whose typography uses `FontFamily(Font(R.font.figtree))`. Figtree from https://github.com/google/fonts/tree/main/ofl/figtree (variable `Figtree[wght].ttf`, renamed `figtree.ttf`).
- [ ] **Step 5: Write the dependency check.** Task `checkNoProprietaryDeps` in `app/build.gradle.kts`: resolves `debugRuntimeClasspath` and `releaseRuntimeClasspath` and fails listing every module whose group starts with `com.google.android.gms`, `com.google.firebase` or `com.google.android.play`. `check` depends on it. Verify it fails: temporarily add `implementation("com.google.android.gms:play-services-location:21.3.0")`, run `./gradlew checkNoProprietaryDeps`, expect FAIL naming it; remove the line.
- [ ] **Step 6: Write `scripts/check-apk.sh <apk>`.** Uses `$ANDROID_HOME/build-tools/<newest>/aapt2 dump permissions` (default `ANDROID_HOME=~/Android/Sdk`); exits 1 printing the offending line if any of `android.permission.INTERNET`, `ACCESS_FINE_LOCATION`, `ACCESS_COARSE_LOCATION` appears (location comes in 7.4, and that plan updates the script), or if `aapt2 dump xmltree --file AndroidManifest.xml` mentions `com.google.android.gms`. Exits 0 with `apk ok: no network, no location, no GMS` otherwise.
- [ ] **Step 7: Build and check.** `free -g`, then `cd android && ./gradlew assembleDebug check && ../scripts/check-apk.sh app/build/outputs/apk/debug/app-debug.apk`. Expected: BUILD SUCCESSFUL, `apk ok: …`.
- [ ] **Step 8: Install on the S23.** `~/Android/Sdk/platform-tools/adb devices` lists the phone; `./gradlew installDebug`; the app opens showing "Brumie". Phone language French → still "Brumie" (same in both).
- [ ] **Step 9: Document.** `CLAUDE.md` Commands gains: SDK location, `cd android && ./gradlew assembleDebug check`, `./gradlew installDebug`, `./gradlew connectedDebugAndroidTest`, `scripts/check-apk.sh android/app/build/outputs/apk/debug/app-debug.apk`, `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings`.
- [ ] **Step 10: Commit** — `build(android): Gradle project, toolchain, no-GMS and no-network checks`.

### Task 2: OpenMapTiles credit

**Files:**
- Modify: `crates/packer/src/main.rs:24-26`, `crates/packer/tests/wrap.rs` (attribution asserts), `crates/viewer/src/overlay.rs:15` and its tests, `testdata/clermont.brumiepack`, `testdata/README.md`, `data/puy-de-dome.brumiepack` (not committed; data/ is local)

**Interfaces:**
- Produces: manifest attribution `© OpenStreetMap contributors · © OpenMapTiles` (no BAN) and `© OpenStreetMap contributors · © OpenMapTiles · Base Adresse Nationale` (with BAN). The fixture carries the second.

- [ ] **Step 1: Update the tests first.** In `wrap.rs`, every expected attribution becomes the new strings above; viewer `FALLBACK_ATTRIBUTION` expectation becomes `© OpenStreetMap contributors · © OpenMapTiles`.
- [ ] **Step 2: Run** `cargo test -p brumie-packer -p brumie-viewer` — Expected: FAIL on the attribution asserts.
- [ ] **Step 3: Change** `ATTRIBUTION`, `ATTRIBUTION_BAN` and `FALLBACK_ATTRIBUTION` to the new strings.
- [ ] **Step 4: Run** the same tests — Expected: PASS.
- [ ] **Step 5: Re-sign the fixture** with the existing search section (copies map and routing byte for byte):
  ```sh
  cargo run -p brumie-packer --release -- add-search --pack testdata/clermont.brumiepack --search data/tmp/clermont.search --ban-date 20261225 --key keys/dev.secret --key-id 0 --out testdata/clermont.brumiepack.new && mv testdata/clermont.brumiepack.new testdata/clermont.brumiepack
  ```
  Same for `data/puy-de-dome.brumiepack` with `data/tmp/puy-de-dome.search`. Add a fixture test in `crates/viewer/src/pack_source.rs` (moves to host in Task 3): `fixture_credits_openmaptiles` asserts the manifest attribution contains `© OpenMapTiles`. Update `testdata/README.md` (attribution line, re-sign command).
- [ ] **Step 6: Full checks, commit** — `feat(packer): credit OpenMapTiles in pack attribution`. Remove the memory note `openmaptiles-attribution-todo` once merged (tell the owner).

### Task 3: `crates/host` — shared pack loading

**Files:**
- Create: `crates/host/Cargo.toml` (`brumie-host`, deps `brumie-core`, `brumie-render-wgpu`, `memmap2`), `crates/host/src/lib.rs`
- Move: `crates/viewer/src/pack_source.rs` → `crates/host/src/lib.rs` (with its tests)
- Modify: `crates/viewer/Cargo.toml`, `crates/viewer/src/{main,app,…}.rs` imports

**Interfaces:**
- Produces:
  ```rust
  pub struct LoadedPack { /* as today */ }
  impl LoadedPack { manifest(), is_official(), start_view(), routing(), search(), key_id() -> u8 }
  impl TileSource for LoadedPack
  pub enum LoadError { Io(String), Pack(brumie_core::pack::PackError), NoMapSection, BadMapSection(String) }
  impl Display for LoadError  // same text the viewer prints today
  pub fn load_pack(path: &Path, extra_keys: &[(u8, PublicKey)]) -> Result<LoadedPack, LoadError>
  pub fn read_public_key(path: &Path) -> Result<PublicKey, String>
  ```
  `LoadError::Io` strings carry the OS error only, never file contents.

- [ ] **Step 1:** Move the file and its tests; change `load_pack`'s error type to `LoadError`; existing tests assert on `to_string()` and keep passing unchanged (`rejects_untrusted` still sees "unknown signing key 0", `rejects_tampered` "does not match"). Add `load_error_kinds`: a missing path gives `LoadError::Io(_)`, 1 KiB of zeros gives `LoadError::Pack(PackError::BadMagic)`, the fixture without keys gives `LoadError::Pack(PackError::UnknownKey(0))`.
- [ ] **Step 2: Run** `cargo test -p brumie-host` — Expected: new test FAILS until `LoadError` exists, then all PASS.
- [ ] **Step 3:** Viewer depends on `brumie-host` and drops its `pack_source` module and `memmap2` dep; it prints `LoadError` with `Display` as before.
- [ ] **Step 4: Full checks, commit** — `refactor: move pack loading into brumie-host`.

### Task 4: Camera pixel ratio

The renderer has no screen density: on the S23 (density about 2.8) the map would be drawn about 3× too small.

**Files:**
- Modify: `crates/core/src/view.rs` (`Camera`), every `Camera { … }` literal in the workspace (15 sites), `crates/render-wgpu/src/tessellate.rs` (`tessellate_overlay`), `crates/viewer/src/app.rs`

**Interfaces:**
- Produces: `Camera { center, zoom, width, height, pixel_ratio: f64 }`. Screen pixels per world unit = `256 · pixel_ratio · 2^zoom`. A non-finite or non-positive `pixel_ratio` counts as 1.0; values clamp to `0.5..=4.0`. Tile zoom selection unchanged (still from `zoom`). Overlay line widths are multiplied by `pixel_ratio`.

- [ ] **Step 1: Write the failing tests** in `view.rs`:
  ```rust
  #[test] fn pixel_ratio_scales_screen_distances() {
      // same center/zoom, ratio 2 vs 1: a world offset maps to twice the screen offset from the center
  }
  #[test] fn pixel_ratio_keeps_tile_count() {
      // ratio 2 on a 2048×1440 viewport selects the same tiles as ratio 1 on 1024×720
  }
  #[test] fn bad_pixel_ratio_is_one() {
      // NaN, 0, -1, inf behave exactly like 1.0
  }
  ```
  And in `tessellate.rs`: `overlay_width_follows_pixel_ratio` (a 6 px line at ratio 2 tessellates to a stroke 12 px wide: compare vertex spread across the line).
- [ ] **Step 2: Run** `cargo test -p brumie-core view` and `cargo test -p brumie-render-wgpu overlay` — Expected: FAIL (no field).
- [ ] **Step 3: Implement.** Add the field; every existing literal gets `pixel_ratio: 1.0`, so reference images stay byte-identical. The viewer sets it from `window.scale_factor()`.
- [ ] **Step 4: Run** all tests, including the reference-image tests — Expected: PASS, no reference image changed.
- [ ] **Step 5: Commit** — `feat(core): camera pixel ratio`.

### Task 5: Camera motion (fling, animated zoom)

**Files:**
- Create: `crates/core/src/view/motion.rs` (turn `view.rs` into `view/mod.rs` if needed)
- Test: unit tests in the same file

**Interfaces:**
- Produces:
  ```rust
  pub const FLING_TIME_CONSTANT_S: f64 = 0.325;   // v(t) = v0 · e^(−t/τ)
  pub const FLING_MIN_SPEED_PX_S: f32 = 50.0;      // below: no fling; motion stops when |v| < this
  pub const ZOOM_ANIMATION_S: f64 = 0.25;          // ease-out cubic
  pub const MAX_STEP_S: f64 = 0.1;                 // dt clamp
  pub struct Motion { /* None | Fling | Zoom */ }
  impl Motion {
      pub fn idle() -> Self;
      pub fn is_active(&self) -> bool;
      pub fn fling(&mut self, velocity_px_s: [f32; 2]);
      pub fn zoom_by(&mut self, camera: &Camera, factor: f64, anchor_px: [f32; 2]); // animated
      pub fn stop(&mut self);
      /// Advances by `dt_s` (clamped to 0..=MAX_STEP_S). Returns `is_active()` after the step.
      pub fn step(&mut self, camera: &mut Camera, dt_s: f64) -> bool;
  }
  ```
  Immediate zoom stays the existing `Camera::zoom_at(factor, screen)`, which gains a guard: factors that are not finite and > 0 do nothing. Fling pans with `pan_pixels`, integrating exactly per step (displacement `v · τ · (1 − e^(−dt/τ))`), and stops once speed drops under `FLING_MIN_SPEED_PX_S`, so total distance is `τ · (v0 − 50)`. The zoom animation applies incremental `zoom_at` factors so the anchor stays put.

- [ ] **Step 1: Write the failing tests:**
  ```rust
  #[test] fn fling_travels_v_tau() { /* v0 = 1000 px/s, step 1/120 s until idle: total ≈ τ·(1000 − 50) ≈ 308.75 px (±1 %), ends idle */ }
  #[test] fn slow_fling_is_ignored() { /* 40 px/s → !is_active() */ }
  #[test] fn stop_cancels_motion() { /* fling, step once, stop → step returns false, camera unchanged by the next step */ }
  #[test] fn zoom_animation_ends_on_target() { /* zoom_by(2.0) from zoom 12: after 0.25 s of steps zoom == 13 exactly, anchor's world point at the same screen pixel (±0.5 px) */ }
  #[test] fn zoom_by_rejects_bad_factors() { /* Motion::zoom_by and Camera::zoom_at with 0, -2, NaN, inf: camera and motion unchanged */ }
  #[test] fn zoom_clamps() { /* zoom_by(1e9) ends at MAX_CAMERA_ZOOM; zoom_by(1e-9) at 0 */ }
  #[test] fn dt_is_clamped() { /* fling then step(600.0) moves exactly as step(0.1); negative/NaN dt moves nothing */ }
  #[test] fn non_finite_velocity_is_ignored() { /* fling([NaN, 1e3]) → idle */ }
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-core motion` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** with `libm::exp`; no allocation.
- [ ] **Step 4: Run** — Expected: PASS; riscv build passes.
- [ ] **Step 5: Commit** — `feat(core): camera fling and animated zoom`.

### Task 6: `crates/ffi` — packs over UniFFI, built by Gradle

**Files:**
- Create: `crates/ffi/Cargo.toml` (`brumie-ffi`, `crate-type = ["cdylib", "lib"]`; features `dev-key`, `bindgen`; `[[bin]] uniffi-bindgen` with `required-features = ["bindgen"]`), `crates/ffi/uniffi.toml` (`[bindings.kotlin] package_name = "org.brumie.ffi"`), `crates/ffi/src/lib.rs`, `crates/ffi/src/pack.rs`, `crates/ffi/src/bin/uniffi-bindgen.rs`
- Modify: `android/app/build.gradle.kts` (cargo + bindgen tasks, JNA, generated sources)
- Create: `android/app/src/androidTest/kotlin/org/brumie/app/FfiPackTest.kt`

**Interfaces:**
- Consumes: `brumie_host::{load_pack, LoadedPack, LoadError}`.
- Produces (UniFFI, Kotlin names in brackets):
  ```rust
  #[derive(uniffi::Object)] pub struct PackHandle   // wraps LoadedPack  [PackHandle]
  #[uniffi::export] pub fn open_pack(path: String) -> Result<Arc<PackHandle>, PackOpenError>  [openPack]
  #[uniffi::export] impl PackHandle { pub fn info(&self) -> PackInfo }
  #[derive(uniffi::Record)] pub struct PackInfo { pack_id: String, build_date: u32, osm_date: u32, ban_date: u32, attribution: String, signature: Signature }
  #[derive(uniffi::Enum)] pub enum Signature { Official, Development }
  #[derive(uniffi::Error)] pub enum PackOpenError { Io, NotAPack, UntrustedKey, Tampered, Corrupt }  [PackOpenException.*]
  ```
  Mapping: `LoadError::Io` → `Io`; `BadMagic`, `UnsupportedVersion` → `NotAPack`; `UnknownKey` → `UntrustedKey`; `BadSignature`, `SectionHashMismatch` → `Tampered`; `Truncated`, `BadManifest`, `SectionOutOfBounds`, `NoMapSection`, `BadMapSection` → `Corrupt`. Variants carry no strings (Kotlin localizes). `Signature::Development` when the pack's key id is 0.
  With feature `dev-key`, `open_pack` passes `[(0, PublicKey(*include_bytes!("../../../testdata/dev.pub")))]` as extra keys; without it, none.
  Gradle: debug variant runs `cargo ndk -t arm64-v8a -P 29 -o <buildDir>/rustJniLibs/debug build -p brumie-ffi --release --features dev-key`; release variant the same without `--features dev-key` into `…/release`. Both run from the repo root with `ANDROID_NDK_HOME` set from `android.ndkDirectory`. Then `cargo run -p brumie-ffi --features bindgen --bin uniffi-bindgen -- generate --library <the .so> --language kotlin --out-dir <buildDir>/generated/uniffi/<variant>`; that dir is a Kotlin source dir of the variant, the jniLibs dir its native libs. Rust is always built `--release` (debug Rust is too slow on a phone).

- [ ] **Step 1: Write the failing Rust tests** (`crates/ffi/src/pack.rs`):
  ```rust
  #[cfg(feature = "dev-key")] #[test] fn opens_fixture_with_dev_key() {
      // info.pack_id == "clermont", signature == Development, attribution contains "© OpenMapTiles"
  }
  #[cfg(not(feature = "dev-key"))] #[test] fn rejects_dev_key_without_feature() { /* Err(UntrustedKey) */ }
  #[test] fn rejects_missing_file() { /* Err(Io) */ }
  #[test] fn rejects_garbage() { /* 1 KiB of zeros → Err(NotAPack) */ }
  #[test] fn rejects_truncated() { /* fixture cut to half its length → Err(Corrupt) or Err(Tampered) — assert it is one of the two */ }
  #[cfg(feature = "dev-key")] #[test] fn rejects_tampered() { /* one byte flipped mid-file → Err(Tampered) */ }
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-ffi` and `cargo test -p brumie-ffi --features dev-key` — Expected: FAIL (crate empty).
- [ ] **Step 3: Implement** `pack.rs` and `uniffi::setup_scaffolding!()` in `lib.rs`. No `println!`.
- [ ] **Step 4: Run** both test commands — Expected: PASS.
- [ ] **Step 5: Gradle wiring** as in Interfaces; add `implementation("net.java.dev.jna:jna:<latest 5.x>@aar")`.
- [ ] **Step 6: Write the instrumented test** `FfiPackTest`: the androidTest assets dir is a Gradle-generated dir holding only a copy of `testdata/clermont.brumiepack`. `opensFixture`: copy to `cacheDir`, `openPack(path).info()` → `packId == "clermont"`, `signature == Signature.DEVELOPMENT`. `rejectsGarbage`: a 1 KiB zero file → throws `PackOpenException.NotAPack`.
- [ ] **Step 7: Run** `free -g`; `./gradlew assembleDebug assembleRelease check connectedDebugAndroidTest` — Expected: BUILD SUCCESSFUL, 2 instrumented tests pass on the S23. `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings` clean.
- [ ] **Step 8: Commit** — `feat(ffi): open signed packs from Kotlin via UniFFI`.

### Task 7: Pack screen

**Files:**
- Create: `android/app/src/main/kotlin/org/brumie/app/pack/PackStore.kt`, `…/pack/PackErrors.kt`, `…/ui/PackScreen.kt`, `…/ui/PackStatusChip.kt`, `…/ui/Attribution.kt`, `…/ui/BrumieApp.kt`
- Modify: `MainActivity.kt`, `res/values/strings.xml`, `res/values-fr/strings.xml`
- Test: `android/app/src/test/kotlin/org/brumie/app/pack/PackStoreTest.kt` (JVM, no native code)

**Interfaces:**
- Consumes: `openPack`, `PackHandle`, `PackInfo`, `Signature`, `PackOpenException` (Task 6).
- Produces:
  ```kotlin
  class PackStore<T>(dir: File, open: (File) -> T) {
      fun current(): T?                         // opens dir/current.brumiepack if present; on any exception deletes nothing and returns null
      fun install(input: InputStream, onProgress: (Long) -> Unit): T   // copies to dir/incoming.tmp, opens it; success → rename over current.brumiepack; failure → delete tmp, rethrow, current untouched
  }
  @StringRes fun PackOpenException.messageRes(): Int
  @Composable fun BrumieApp()   // no pack → PackScreen; pack → map screen (placeholder until Task 8)
  ```
  The real `open` is `{ f -> openPack(f.path) }`. `install` and `current` run on `Dispatchers.IO`. The picker is `ActivityResultContracts.OpenDocument()` with `arrayOf("*/*")` (packs have no MIME type).
  Exact strings (`values/` / `values-fr/`):

  | id | English | French |
  |---|---|---|
  | `app_name` | Brumie | Brumie |
  | `pack_load` | Load a map pack | Charger une carte |
  | `pack_change` | Change map pack | Changer de carte |
  | `pack_checking` | Checking the map pack… | Vérification de la carte… |
  | `pack_official` | Signed by Brumie, verified | Signée par Brumie, vérifiée |
  | `pack_dev` | Signed with development key | Signée avec la clé de développement |
  | `pack_dates` | Built %1$s · OSM %2$s · BAN %3$s | Créée le %1$s · OSM %2$s · BAN %3$s |
  | `err_io` | Could not read the file. | Impossible de lire le fichier. |
  | `err_not_a_pack` | This file is not a Brumie map pack. | Ce fichier n’est pas une carte Brumie. |
  | `err_untrusted` | Rejected: signed with an unknown key. | Refusée : signée avec une clé inconnue. |
  | `err_tampered` | Rejected: the file was modified or damaged. | Refusée : le fichier a été modifié ou endommagé. |
  | `err_corrupt` | Rejected: the file is damaged. | Refusée : le fichier est endommagé. |

  Dates are `yyyymmdd` `u32`s shown with the locale's medium date format; `0` shows `—`. The dev-key chip uses a warning icon in neutral grey, never hazard orange `#FF7A2F`. Attribution (the manifest string) sits bottom-right, always visible on the map screen.

- [ ] **Step 1: Write the failing JVM tests** (`PackStoreTest`, temp dir, fake `open` that throws for files starting with byte `0x00`):
  ```kotlin
  @Test fun install_then_current_returns_pack()
  @Test fun failed_install_keeps_current()      // good install, then bad install throws; current() still opens the first; no incoming.tmp left
  @Test fun corrupt_current_returns_null()      // current file replaced by zeros → current() == null
  @Test fun every_error_has_a_message()         // each PackOpenException subclass maps to a distinct string id
  ```
- [ ] **Step 2: Run** `./gradlew testDebugUnitTest` — Expected: FAIL (no `PackStore`).
- [ ] **Step 3: Implement** the store, error mapping, screens and strings. The pack screen shows `pack_load`, a progress line with `pack_checking` while installing, and the error message in place on failure.
- [ ] **Step 4: Run** `./gradlew testDebugUnitTest assembleDebug check` — Expected: PASS.
- [ ] **Step 5: Phone check.** `adb push testdata/clermont.brumiepack /sdcard/Download/`; `./gradlew installDebug`; pick it → placeholder map screen shows the dev-key chip and attribution; kill and relaunch → reopens without picking; pick a PDF → `err_not_a_pack`, previous pack still there. Switch the phone to French → French strings.
- [ ] **Step 6: Commit** — `feat(android): load and verify a map pack`.

### Task 8: Map on screen

**Files:**
- Create: `crates/ffi/src/map.rs`, `crates/ffi/src/windows.rs` (`#[cfg(target_os = "android")]`), `android/app/src/main/kotlin/org/brumie/app/map/{NativeWindows.kt,RenderThread.kt,MapScreen.kt}`
- Modify: `crates/render-wgpu/src/lib.rs` (`render` signature), `crates/viewer/src/app.rs`, `crates/ffi/Cargo.toml` (Android-only deps `jni`, `ndk` + `rwh_06`, `raw-window-handle`; `wgpu`, `pollster`)
- Test: Rust tests in `map.rs`; `android/app/src/androidTest/kotlin/org/brumie/app/MapLifecycleTest.kt`

**Interfaces:**
- Consumes: `PackHandle` (Task 6), `Camera.pixel_ratio` (Task 4), `Motion` (Task 5).
- Produces:
  ```rust
  // render-wgpu
  pub struct RenderOutcome { pub pending_tiles: usize }
  pub fn render(&mut self, device, queue, target, camera, style, source, max_new_tiles: usize) -> RenderOutcome
  // Prepares at most `max_new_tiles` uncached tiles this frame (most central first); the rest
  // are drawn on later frames. The viewer passes usize::MAX (unchanged behaviour, same images).

  // ffi
  pub const MAX_NEW_TILES_PER_FRAME: usize = 2;
  #[derive(uniffi::Object)] pub struct MapView   // Mutex inside; Send + Sync
  #[uniffi::export] impl MapView {
      #[uniffi::constructor] pub fn new(pack: Arc<PackHandle>, pixel_ratio: f32, dark: bool) -> Arc<Self>;
      pub fn attach_surface(&self, window_id: u64, width: u32, height: u32) -> Result<(), MapError>;
      pub fn resize(&self, width: u32, height: u32);
      pub fn detach_surface(&self);              // drops the wgpu surface and releases the window
      pub fn set_dark(&self, dark: bool);
      pub fn render_frame(&self, frame_time_nanos: i64) -> bool;  // true: call again next vsync
      pub fn camera_zoom(&self) -> f64;          // for tests; never expose the center
      pub fn frames_rendered(&self) -> u64;      // frames drawn to a surface since creation
  }
  #[derive(uniffi::Error)] pub enum MapError { NoWindow, NoAdapter, SurfaceFailed }
  ```
  JNI, in `windows.rs`: `Java_org_brumie_app_map_NativeWindows_acquire(env, _class, surface) -> jlong` wraps `ndk::native_window::NativeWindow::from_surface` (which takes a reference), stores it in a process-wide `Mutex<HashMap<u64, NativeWindow>>` under a fresh id ≥ 1 and returns the id (0 on failure); body inside `catch_unwind`. `attach_surface` takes the window out of the registry by id (unknown id → `NoWindow`), so each window is used once and released when the surface drops. Kotlin: `object NativeWindows { external fun acquire(surface: Surface): Long }` with `System.loadLibrary("brumie_ffi")`.
  wgpu on Android: `Backends::VULKAN`, adapter compatible with the surface, device created on the first attach and kept across detach/attach, surface recreated per attach, `PresentMode::Fifo`, non-sRGB format preferred (as the viewer). Camera starts at `LoadedPack::start_view()`; style `Style::day()`/`Style::night()`.
  `render_frame` returns true while `Motion` is active or tiles are pending; it returns false (draws nothing) without a surface.
  Kotlin `RenderThread`: a `HandlerThread("brumie-render")`; its `Choreographer` posts a frame callback only when a frame was requested or the last `renderFrame` returned true. `SurfaceHolder.Callback`: `surfaceCreated` → `acquire` + `attachSurface` on the render thread; `surfaceChanged` → `resize`; `surfaceDestroyed` → `detachSurface` on the render thread and **wait for it** before returning. `MapScreen` is an `AndroidView` of the `SurfaceView` under the Task 7 chip and attribution; `isSystemInDarkTheme()` drives `setDark`; `pixel_ratio` = `resources.displayMetrics.density`.

- [ ] **Step 1: Write the failing tests.** Renderer: `tile_budget_spreads_work` (headless, fixture: with `max_new_tiles = 1` the first frame reports `pending_tiles > 0`, repeated frames reach 0, and the final image equals one `usize::MAX` frame). ffi (`map.rs`, `dev-key` feature):
  ```rust
  #[test] fn idle_without_surface_needs_no_frame()   // new MapView: render_frame(0) == false
  #[test] fn detach_then_attach_keeps_camera()       // set zoom via internal camera, detach, camera_zoom() unchanged
  ```
- [ ] **Step 2: Run** `cargo test -p brumie-render-wgpu tile_budget` and `cargo test -p brumie-ffi --features dev-key map` — Expected: FAIL.
- [ ] **Step 3: Implement** the renderer budget (viewer passes `usize::MAX`; reference images unchanged), then `map.rs`, `windows.rs`, the Kotlin side.
- [ ] **Step 4: Run** Rust tests — Expected: PASS. `cargo ndk -t arm64-v8a clippy -p brumie-ffi -- -D warnings` clean.
- [ ] **Step 5: Write the instrumented test** `MapLifecycleTest.map_survives_background_and_resume`: install the fixture through `PackStore` into the app's files dir, launch `MainActivity` with `ActivityScenario`, reach the screen's `MapView` through a debug-only holder (`MapDebug.current`, set by `MapScreen` in debug builds) and wait until `framesRendered()` > 0; `moveToState(CREATED)`, then `RESUMED`; frames rendered keeps increasing within 2 s; no crash. Run `./gradlew connectedDebugAndroidTest` — Expected: PASS.
- [ ] **Step 6: Phone check.** `./gradlew installDebug`: the Clermont fixture map draws full screen at the right size (streets look like the viewer at the same zoom, not tiny), day and night follow the system theme, rotation and screen off/on bring the map back.
- [ ] **Step 7: Commit** — `feat(android): draw the map with wgpu on a SurfaceView`.

### Task 9: Gestures, 120 Hz, frame stats, owner check

**Files:**
- Create: `crates/ffi/src/stats.rs`, `android/app/src/main/kotlin/org/brumie/app/map/{MapGestures.kt,RefreshRate.kt,FrameStatsOverlay.kt}`
- Modify: `crates/ffi/src/map.rs`, `MapScreen.kt`, `RenderThread.kt`
- Create: `docs/superpowers/followups/plan-4-deferred.md`
- Modify: `.superpowers/RESUME.md`

**Interfaces:**
- Consumes: `Motion`, `Camera::zoom_at` (Task 5), `MapView` (Task 8).
- Produces:
  ```rust
  #[uniffi::export] impl MapView {
      pub fn pan(&self, dx: f32, dy: f32);
      pub fn zoom_by(&self, factor: f32, x: f32, y: f32);            // pinch, immediate
      pub fn animate_zoom_by(&self, factor: f32, x: f32, y: f32);    // double tap: 2.0
      pub fn fling(&self, vx: f32, vy: f32);                          // px/s
      pub fn stop_motion(&self);
      pub fn frame_stats(&self) -> FrameStats;
  }
  #[derive(uniffi::Record)] pub struct FrameStats { fps: f32, p95_interval_ms: f32, p95_render_ms: f32, frames: u64 }  // frames == frames_rendered()
  pub const STATS_WINDOW: usize = 120;          // last 120 frame intervals, fixed ring buffer
  pub const STATS_GAP_RESET_MS: f32 = 100.0;    // a longer interval empties the window (idle is not a slow frame)
  ```
  `render_frame` feeds `dt = (frame_time − previous) / 1e9` to `Motion::step` (which clamps it) and records the interval and the time spent inside `render_frame`.
  Kotlin: one `pointerInput` on a transparent `Box` over the map: first pointer down → `stopMotion()`; one-finger drag → `pan`; two-finger transform → `zoomBy` around the centroid plus `pan` by the centroid's move; release → `fling` with Compose `VelocityTracker` velocity; double tap → `animateZoomBy(2f, x, y)`. Every call is followed by `renderThread.requestFrame()`.
  120 Hz: `RefreshRate.apply(activity)` sets `window.attributes.preferredDisplayModeId` to the display mode with the highest refresh rate at the current resolution; on `surfaceCreated` (API ≥ 30) `holder.surface.setFrameRate(thatRate, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)`. With no frame requested the render thread posts nothing.
  `FrameStatsOverlay`: debug builds only (`BuildConfig.DEBUG`), top-right, text `"%.0f fps · p95 %.1f ms · cpu %.1f ms"`, refreshed 4×/s. No coordinates.

- [ ] **Step 1: Write the failing Rust tests** (`stats.rs`):
  ```rust
  #[test] fn steady_120hz() { /* 200 intervals of 8.333 ms → fps in 119.5..=120.5, p95_interval_ms in 8.3..=8.4 */ }
  #[test] fn one_slow_frame_in_window() { /* 119 × 8.333 ms + 1 × 30 ms → p95 still ≈ 8.33 */ }
  #[test] fn stats_reset_after_gap() { /* 120 × 8.333 ms, then a 2 s interval → window empty: fps 0.0, frames counter still counts */ }
  ```
  And in `map.rs`: `fling_requests_frames_until_idle` (no surface needed: `fling(2000, 0)` → `render_frame` returns true for successive 8.333 ms frame times, then false within 3 s of simulated time).
- [ ] **Step 2: Run** `cargo test -p brumie-ffi --features dev-key` — Expected: FAIL.
- [ ] **Step 3: Implement** `stats.rs`, the `MapView` gesture methods, the Kotlin gestures, refresh rate and overlay. `render_frame` must keep rendering while a motion is active even without new input (that is what keeps a fling going).
- [ ] **Step 4: Run** all checks (Rust, Gradle `check`, `check-apk.sh`, `connectedDebugAndroidTest`) — Expected: PASS.
- [ ] **Step 5: Owner check on the S23.** Ask the owner to set Settings → Display → Motion smoothness → Adaptive. `adb push data/puy-de-dome.brumiepack /sdcard/Download/`, `./gradlew installDebug`, load the pack (this also exercises the 109 MB copy and verification). The owner pans, flings, pinches, double-taps. Expected: the overlay shows about 120 fps while moving, p95 under 8.3 ms; the map stays still and the overlay stops updating when nothing moves; a touch stops a fling at once. Screenshot with `adb exec-out screencap -p > ~/Pictures/Screenshots/brumie-4-1.png` for the record.
- [ ] **Step 6: Record** in `docs/superpowers/followups/plan-4-deferred.md`: measured fps and p95 (pan, fling, pinch; Clermont and Puy-de-Dôme), pack copy and verify time, any stutter when new tiles load (input for the tile work in 7.3), and anything the owner noticed. Update `.superpowers/RESUME.md` (state, next step 7.2).
- [ ] **Step 7: Commit** — `feat(android): gestures, 120 Hz, frame stats`.
