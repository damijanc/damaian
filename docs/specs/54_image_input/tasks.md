# Spec 54 tasks

**Started:** 2026-12-21 (planned 2026-12-11) — **Done:** 2027-01-01

Implementation plan for [`proposal.md`](proposal.md). The code survey, the
decisions taken while planning (D1–D12) and the owner's decisions (O1–O6,
all accepted as recommended on 2026-12-11) are in [`context.md`](context.md).

## Global constraints

- One task, one session (AGENTS.md).
- **Decisions.** O1–O6 were all decided on 2026-12-11 (context.md). Build
  them as recorded there: Task 1 uses O1 and O2; Task 2 O3; Task 5 O4; Task 7
  O1, O2 and O6; Task 9 O5. A task that finds a recorded decision unworkable
  stops and asks rather than choosing another answer.
- **No real provider in automated tests.** Tests drive `MockModelTransport` or
  `DAMAIAN_MOCK_MODEL_RESPONSE`. A test that calls a real provider or a local
  Ollama is `#[ignore]` with a doc comment giving the exact command, the
  environment it needs and what it writes, and uses a temporary
  `DAMAIAN_DATA_DIR`.
- **Test images are generated or checked in, never real screenshots.** Fixtures
  are small synthetic images (solid colours, gradients). None shows text that
  looks like a credential.
- **Security boundaries hold.**
  - No code path accepts an image by URL (proposal §5.4). No engine function
    in this spec takes a URL; no shell route accepts one.
  - Image bytes never reach the audit log, the session log, stdout, stderr, a
    paused-turn file or an export. Records carry `ImageRef`s only.
  - The text path's redaction is unchanged. Base64 is added after every
    scanned piece is assembled, and nothing scans or rewrites it.
  - `supports_image_input` and `image_token_rule` are provider keys and are
    refused from repository scope; the overlay classification names them.
  - No configuration value, of any scope, makes an agent-captured screenshot's
    inclusion automatic.
- **No image, no change.** With no image attached, every request body is
  byte-identical to today's and every estimate is unchanged. Each task that
  touches a request or an estimate adds the assertion.
- **No silent drop.** Where images are not allowed, the attempt fails with the
  reason; no request is ever built with an attached image removed.
- **Order (file overlap).** Tasks run in number order, one at a time, except:
  - Tasks 1 and 2 may run together. Task 1 adds a new engine module, `lib.rs`
    exports and dependencies (`Cargo.toml`, `Cargo.lock`); Task 2 edits
    `provider_capabilities.rs`, `provider_probe.rs` (one enum variant) and
    `config.rs`. If both edit `lib.rs`, the second rebases.
  - Task 3 needs Tasks 2 and 4; Task 5 needs Tasks 1, 2 and 4. Tasks 3 and 5
    may run together (Task 3 holds the probe and capability modules, Task 5
    `chat/`, `context_manager.rs` and `session.rs`).
  - Against other specs: Task 2 edits `config.rs` and Task 4 `model.rs`, so
    neither runs beside #117 Task 4. Task 5 edits `chat/` and
    `context_manager.rs`, so it never runs beside #118 Task 4 or #117 Task 4.
    Task 3 edits `provider_probe.rs`, so not beside #117 Tasks 5 or 7. Task 6
    edits `routes.rs` and `turn_api.rs`, so not beside #117 Task 6. Task 7
    edits `app.js`, `index.html` and `style.css`, so not beside #117 Task 6 or
    #118 Task 6. The README's pairing rule applies.
  - Task 9 is the owner's live run and close-out; it needs a vision provider
    (O5) and runs last.
- **Checks:** scoped checks per task, listed in each task, plus
  `scripts/quality-gate.sh fmt node lint typos deny` and
  `npm run specs:check -- --strict`. The workspace clippy and test suite stay
  with CI (AGENTS.md).
- **UI changes** are checked in the running app with
  `serves_the_ui_for_manual_inspection` on its own port
  (`DAMAIAN_UI_INSPECTION_PORT`, never 4765) and its own data directory,
  stopped by PID. Never write to the user's data directory.

| Task | State | Durable result |
|---|---|---|
| 1 · Image store and normalisation (req 8; D4; O1, O2) | Done 2026-12-23 | **Landed:** new engine module `images.rs`: `ImageRef`, `ImageProvenance`, `ImageFormat`, `ImageError` (every message is written to be shown as is), `sniff`, `normalise(bytes, provenance, caps) -> Normalised` and `ImageStore` over `<data_dir>/images/<sha256>.<ext>`. O2's caps are constants there, with `ImageCaps::default()`; `MAX_IMAGES_PER_MESSAGE` is defined here and enforced by Task 5. **Choices the spec left open:** a JPEG is re-encoded as JPEG at quality 85, every other format as PNG, and a PNG over the encoded cap as JPEG; every image is re-encoded even under all caps, which drops its metadata (camera, location); transparency becomes white in a JPEG; `put` replaces a damaged stored file and leaves an intact one alone. **Found in review:** dropping the metadata also dropped a photo's orientation, so a phone photo would have been stored on its side. It is now applied to the pixels first, and `original_width`/`original_height` are the upright dimensions. Reading the orientation goes through `into_decoder`, which skips the allocation check `decode` makes, so `decode_upright` makes it itself. **Tests:** `tests/images.rs`, 15 tests: the task's list plus orientation and a small PNG declaring 30,000×30,000 pixels. **Dependencies (O1):** `image` 0.25.6 (png, jpeg, gif, webp only) and `base64` 0.22.1, unused until Task 4. `cargo deny check` passes with no new licence. **Release build:** `damaian` 17,813,264 bytes (17,715,680 before) and `damaian-desktop-shell` 23,104,688 (23,006,592 before), about 98 kB each; the earlier figures are from a slightly older `main`, and nothing calls the module yet, so measure again after Task 6. A clean release build took 121 s against 248 s before, which says more about the machine than the change. **Checks:** clippy for `workspace-engine`, `desktop-shell` and `damaian-cli`, the fast checks and `tests/images.rs` pass locally; the workspace gate is left to CI. |
| 2 · Capability, provider keys, combination rule and token rule (req 3, 4; D3; O3) | Done 2026-12-22 | **Landed:** `Capability::ImageInput` and `ProbeStep::ImageInput`, last in both `ALL`s; `probe` records the step `NotTested` and sends nothing for it. `ModelProviderConfig` and its overlay gain `supports_image_input` and `image_token_rule`. `ImageTokenRule { formula, max_tokens }` with `ImageTokenFormula::{PixelsPerToken, Fixed, Patches, Tiles}`, `estimate(width, height) -> u64`, `parse` and `Display`; the default is 750 pixels per token. `deepseek` sets `fixed 1024`; no built-in declares support. `Config::image_input(provider, model) -> ImageInputPermission` is the one combination rule; it reads the profile for `model_base_url` when the provider is the active one, else for the provider's own `base_url`. **Choices the spec left open:** the config syntax (proposal §5.6); the patch multiplier is held in thousandths, so 1000 patches × 1.2 is 1200 and not 1201; the tile steps only shrink and round down, per OpenAI's guide (checked 2026-12-22); declared `true` with an inconclusive probe is allowed, because it is not "observed unsupported"; a stale profile still counts (#117 O4). **Tests:** every row of the rule, repository refusal and report, both keys' round trip, and each formula, with 1024×1024 at 1.2 = 1,229. Scoped clippy is clean and all tests of `workspace-engine`, `desktop-shell` and `eval-harness` pass locally (15 socket, watcher and timeout tests only outside the agent's sandbox). The workspace gate is left to CI. **Deviations:** the new fields touch every `ModelProviderConfig` literal, so test files in three crates changed. `tests/config_reference.rs` and `tests/permission_profiles.rs` require a new key to be documented and named, so `docs/CONFIGURATION.md` has two short rows (Task 8 finishes them) and `effective_policy.rs` two labels. `classify_overlay_fields!` works per overlay field, so the keys are covered by `model_providers => Capability` and named in `present_fields`. **For Task 3:** `tests/provider_probe.rs` expects `ImageInput` to be `NotTested` on a fully capable provider; change that with the step. The refusal text already mentions "the provider test with the image step". `PROBE_VERSION` is unchanged: a stored profile without the entry reads as not tested. **For Tasks 4 and 5:** take the rule from `ImageInputPermission::Allowed { rule, .. }`. OpenAI's guide says an image over 30,000 patches is rejected, not resized; the estimate only caps the count, as O3 says. |
| 3 · The probe's image step and calibration (req 3, 4; D3) | Done 2026-12-24 | **Landed:** `probe_with_options(.., ProbeOptions { image })`; `probe` keeps its signature and never runs the step. The image is `crates/workspace-engine/assets/probe_image.png` (825 bytes, 256×256, yellow left and green right), with its hash, size and colours as constants. `ModelCapabilityProfile::image_calibration` holds `ImageCalibration`. **Choices:** yellow and green, because red and blue is what a model that saw nothing would most likely guess; the colour words in the answer must be exactly those two, in order, so a list of guesses does not pass. The image step allows 1,024 output tokens, not the 64 of the other steps, because a model may think first. The request without the image is sent only when the model saw the image and reported usage, so the step costs one or two requests. **Deviation:** the plan recorded every HTTP error as `Unsupported`. A rate limit, server error, exhausted balance or authentication failure, an empty answer, and an answer cut off by its token ceiling are `Inconclusive`, because none is about images and `Unsupported` overrides the user's own `supports_image_input = true`. **`PROBE_VERSION` stays 1:** the other steps are unchanged, and a profile stored earlier still reads correctly as not tested for images, so a bump would mark every profile stale for nothing. **Offering the step:** #117 Tasks 5 and 6 are not built, so they add `--image` and the checkbox; recorded there. A run without the step replaces the stored profile, image result included, which those tasks must handle. **Tests:** `tests/provider_probe.rs` covers each outcome, the exact image sent and the stored calibration. **Live, 2026-12-24:** `deepseek-v4-flash` named both colours, so sending an image works against a real provider. That run stored no calibration. The likely cause is that a thinking model spends its allowance on the question without an image and answers nothing, which the adapter reports as an error. The figure is now read from the response itself, with a test; this has not been repeated live. **Checks:** 3,797 tests in the engine, shell, CLI and eval crates passed. After the calibration change below, clippy for the engine and `provider_probe` (28) passed again; the workspace clippy and test suite are left to CI. |
| 4 · Message shape, serialisation and estimates (req 3, 4, 5; D1, D2) | Done 2026-12-23 | **Landed:** `ModelMessage.images` and `ModelMessage::user_with_images`; the `ImageSource` trait (`images.rs`), implemented by `ImageStore`; `estimate_request_tokens` and `estimate_messages_tokens` in `model.rs`, now used by request preparation, within-turn compaction, the task budget check, the mock, the adapter's figure for a call with no reported usage, and the turn loop's stop, crash-marker and audit figures. **Shape, differing from the plan:** the image form is not a public argument. `model_request_json` and `provider_messages_json` keep their signatures and are the estimating form (a fixed placeholder); the sending form is private to the adapter, because only it can fail. Both go through one message writer and one body writer. `ModelRequest` gained `image_token_rule`, filled from the new `Config::image_token_rule()` for a turn and never written to the body, so every caller holding a request can measure it. **For Task 3:** the probe builds its adapter directly, so it must call `with_image_source` with its embedded image. An adapter with no source refuses a request carrying an image. **For Task 5:** images on any role but `user` are refused at send. `chat/prompt.rs` still measures a conversation by its text alone. **Found while building:** the body went to curl as one config line, and curl (8.7.1) refuses a line over 10 MB, so a message with two or three images near the cap could never have been sent. A body over 4 MiB is now split over several `json` lines, which curl joins without a separator; no part may begin with `@`, which curl reads as a file name. `json` needs curl 7.82 or later. Smaller bodies are sent exactly as before. **Tests:** `tests/image_messages.rs` (13) and two in `model.rs`, one of them ignored because it runs curl against a local port (run by hand on 2026-12-23: a 24 MB body arrived unchanged). The text-only body is compared with one recorded before the change. The old paused turn is covered at the message level, where the new field is. **Checks:** clippy, all 3,788 tests of `workspace-engine`, `desktop-shell`, `damaian-cli` and `eval-harness`, the deterministic evaluation tier and the fast checks pass locally; the workspace gate is left to CI. |
| 5 · Turn wiring: capability check, history, manifest, audit, export (req 3, 4, 7, 8; D7, D8, D10–D12; O4) | Done 2026-12-24 | **Landed:** `ChatTurnOptions.images`; the new `chat/turn_images.rs` with the capability check, the manifest rows and the `image_included` audit; `ChatMessage.images` and `SessionStore::append_message_with_images`; `ContextManifest.images` (`ManifestImage { image, tokens, estimated }`); the history placeholder; the export's image lines, sentence and `imagesNotScanned`. Without images the session log, the manifest and a paused turn's file gain no field. **Choices the spec left open** (proposal §5.7): a refused model, more than four images, or a malformed reference is refused before a session or task exists, so nothing is recorded; a recorded turn that resumes on another model (context review, any other pause, provider fallback) is checked again and ends `Failed` with the kind `image_input_refused`. The manifest rows are not in `totalTokens` and do not shrink the budget the text is packed into; the request-size checks count them. The placeholder is added after truncation and counts in the conversation window and in a summary's quoted objective. **D12:** a plan handed to a worker carries the placeholder. `edit.rs` is unchanged: a one-shot edit has no conversation block and takes no images, so there is nothing to write a placeholder into. **Known limit:** the continuation after a patch's checks is a new request built from the history, so it carries the placeholder, not the image. **For Task 6:** the shell's `message_json` (`ds/src/json.rs`) does not write `ChatMessage.images` yet, so a reloaded transcript has no references until it does; the turn routes fill `ChatTurnOptions.images`. **For Task 7:** a refused turn leaves no trace in the session, so the composer must keep the prompt and the images; the context panel must add `manifest.images` to its total. **Tests:** `tests/image_turn.rs`, 14 tests, over a scripted transport of its own that shares the sent bodies with the test, because `MockModelTransport` moves into the adapter. **Checks:** clippy for the workspace without `desktop-app`, the 3,200 tests of `workspace-engine`, the 602 of `desktop-shell`, `damaian-cli` and `eval-harness` (14 socket and file-watcher tests only outside the agent's sandbox), the deterministic evaluation tier and the fast checks pass locally; the workspace gate is left to CI. |
| 6 · Shell routes (req 1, 2, 3; D5, D9) | Done 2026-12-24 | **Landed:** the new `image_api.rs` with `POST /api/image`, `POST /api/image-from-path`, `POST /api/image-from-diagnostic`, `GET /api/image?hash=` and `GET /api/image-permission`; `images` on `/api/ask` and `/api/ask-stream`; `images` on a message in the session payload. All five new routes are UI routes: storing an image sends nothing. The request head is now read before the body, so an oversize upload is answered with 413 unread; what the client is still sending is then discarded for at most two seconds, because closing at once would reset the connection and lose the reason. **Also landed:** a provider fallback that does not accept images is no longer offered to a turn that carries them (proposal §5.7, spec 56 §5.2); the check at resume stays. **Choices the spec left open:** a hash does not say who attached the image, so `ImageStore::find(hash)` rebuilds the reference from the store, and an empty `<sha256>.captured` file marks an agent capture. An image that arrived both ways stays "captured". The diagnostic route accepts any artifact that is an image, not only the kind `screenshot`, because the card shows those too. **Tests:** `ds/src/image_route_tests.rs` (13), three in `tests/images.rs`, and in `tests/image_turn.rs` two new ones for the offer and the resume check rewritten, since its old setup is no longer offered. **For Task 7:** the first three routes answer `{ image, originalWidth, originalHeight, downscaled, estimatedTokens }`, or `{ error }` worded to be shown, with 400, 413, 415 or 500. `/api/image` takes the raw bytes as the body and `repo`, `model_provider` and `model` in the query; the other two take them as form fields. `/api/image-from-diagnostic` takes `session_id`, `diagnostic_id` (the record's `id`) and `artifact`, the index in the whole `report.artifacts`, not in the card's filtered list. `/api/image-permission` answers `{ provider, model, allowed, source, reason, maxImages }`; ask it again when the model changes. Storing does not check it, so the composer must. `GET /api/image` needs the API token, so a thumbnail is fetched into a blob URL as `loadWebDiagnosticArtifact` does. A message sent while a turn runs goes to `/api/session-note`, which carries text only: the composer must keep the images or refuse, never drop them. No other turn route reads `images`. **Release size**, measured on 2026-12-24 as Task 1's row asks: `damaian` 17,964,672 bytes and `damaian-desktop-shell` 24,083,056, against 17,715,680 and 23,006,592 before the image store, so about 0.25 MB and 1.1 MB more. That includes the other work merged since. **Checks:** clippy for `desktop-shell` and `workspace-engine`, all 436 tests of `desktop-shell`, 1,060 of `workspace-engine` (its unit tests and the seven test files on images, provider limits, capabilities and fallback pauses) and the fast checks pass locally; the workspace gate is left to CI. |
| 7 · Desktop: attach, paste, drop, preview and screenshot inclusion (req 1, 2, 4, 5, 6; D6, D9; O6) | Done 2026-12-30 | **Landed:** in `app.js`, `index.html` and `style.css`: **Add image** in the attach menu, paste, drop, the attachment chips, the first-use notice, the full-size viewer, **Include in next message** there for a diagnostic screenshot, thumbnails with **Include again** in the transcript, and the inspector's image rows, which its total counts. Every way to attach goes through `attachImages`: permission, notice, then storing. No Rust route changed. **Choices the spec left open** (proposal §5.7): images belong to their session, as typed text does, and are lost on a reload of the window. A message to a running turn and changes to a waiting plan carry text only, so Send refuses with a reason and keeps text and images. Send also waits while an image is being stored. A failed or stopped turn gives its images back with the prompt. A captured image has no one-click **Include again**: O6 outranks O4, so it is included again from its full-size view. **Add file** sends an image to the image flow too (D9). Text on the clipboard always pastes as text, even with a picture beside it. **Add image** uses `aria-disabled`, not `disabled`, so the keyboard reaches it and choosing it says why. The notice is remembered only when accepted (`damaian:imageNoticeAccepted`). With images attached, a provider without native tools takes the turn, not the one-shot patch route. **Known limits:** the estimate comes with storing, so after a model change the chip names the model it was made for, and an image included again after a reload reads "Tokens not estimated yet"; the inspector shows the figure once sent. **Ask again** on an exhausted turn sends no images. Screenshots of sessions older than recorded diagnostics are only shown. **Tests:** `ds/src/image_ui_tests.rs`, 4 source assertions for the promises (viewer-only inclusion, no silent drop, permission and notice first, text paste). **Checked in the running page** on port 4898 with temporary data, a mock response, one provider that allows images and one that does not, and synthetic images: paste, picker, drop (with a text file beside it, a fake PNG and a fifth image), a downscaled image, a duplicate, notice declined and accepted, the refused state, a model change both ways, removal and where the focus goes, a refused request, a sent message, reload, session switch, **Include again**, the inspector, and a screenshot from a diagnostic card, refused and included. Page errors seen: only the expected refusals and `commit-status`, because that folder is no Git repository. **Not checked:** the packaged app. The picker and drop ran against stubs of the Tauri calls and paste used a made-up clipboard event, so the real dialog, a real drag and a real ⌘V in the macOS webview are open. The running-turn refusal was driven with a simulated turn; the plan refusal is covered by a source assertion only. A small spacing change below the chips was made after the last look. **For Task 8:** the wording to match is in `IMAGE_LIMITATION` and `confirmImageNotice`; `docs/CONFIGURATION.md` still says that nothing attaches an image yet. **For Task 9:** try ⌘V, a drag from Finder and the file dialog in the real app first. **Checks:** `node --check`, `lint:web`, clippy for `desktop-shell`, all 600 tests of `desktop-shell` (13 socket tests only outside the agent's sandbox), the fast checks and `specs:check --strict` pass locally; the workspace gate is left to CI. |
| 8 · Documentation of the limitation and the keys (req 5, 7) | Done 2026-12-30 | **Landed:** "Images in a message" in `USER_GUIDE.md` and in `TROUBLESHOOTING.md`, `images/` in its table of the data directory and under what is not safe to share, and the row of `supports_image_input` in `CONFIGURATION.md`. That row and the one of `image_token_rule` already said that a repository cannot set them. **Found:** no built-in provider declares image support, so images are refused at first with every provider. #117 Task 6 (the test button) lets a user settle that inside the app, so it should be in the same release as Task 7. Both pages name the button. |
| 9 · Live run, calibration and close-out (req 3, 4; O5) | Done 2027-01-01 | **Live run (owner, 2027-01-01, DeepSeek `deepseek-v4-flash`):** `probe_runs_against_a_real_provider` with the image step passed and observed image input; the 256×256 test image cost 184 tokens (249 with it, 65 without). **Test model** with images said Image input Supported and "The test image cost 184 tokens."; a pasted synthetic 900×560 bar chart was described correctly (heading, tallest bar, its colour); a browser diagnostic screenshot of 160×90 included from its full-size view with **Include in next message** had both shapes described correctly. The composer showed "~1,024 tokens, estimated" for both, because the built-in rule was then `fixed 1024`. **Calibration:** measured image-only tokens were 64×64 184, 128×128 184, 256×256 184, 512×512 184, 640×480 206, 768×768 382, 1024×1024 652, 1280×800 642, 1568×400 392, 1300×1300 994, 1568×1568 994; the O3 rule did not match within a quarter. **Landed:** `ImageTokenRule.min_tokens` added in the style of `max_tokens` (parse accepts `min_tokens N`/`max_tokens N` in either order, rejects `min > max`, Display canonical), and the built-in `deepseek` rule changed to `pixels_per_token 1600 min_tokens 184 max_tokens 1024` — every measurement within 7%. The provider editor's test result now returns `imageEstimate` and `imageEstimateOff` and says in plain words when the measured test image differs from the rule's estimate by more than a quarter, naming `model_provider.<id>.image_token_rule` and what to do. Proposal §5.6/§7, `context.md` O3, `CONFIGURATION.md`, `USER_GUIDE.md`, `TROUBLESHOOTING.md`, `README.md`, `CHANGELOG.md`, and #117's §5.8 notes updated. Also removed an unused `taskOffersShown` variable in `app.js` that made `npm run lint:web` fail (no behaviour change). **Checks:** `scripts/quality-gate.sh fmt node lint typos deny` ok; scoped clippy for `workspace-engine` and `desktop-shell` clean; `provider_capabilities`, `repository_config_trust`, `config_reference` and `provider_probe` (131 passed, 3 skipped), engine `config::` lib tests (12), image tests `images`/`image_messages`/`image_turn` (47), and desktop-shell `provider_test_route` tests (12) pass; `npm run specs:check -- --strict` passes. The workspace clippy and test suite are left to CI, and the Quality workflow has not run on this change yet, so no CI record is claimed. |

**CI (2026-12-24):** the full seven-check gate passed in CI on 2026-12-24 for the
`main` push that contains Tasks 1 to 6 (Quality run 51564105303). Rows above that
leave the workspace checks to CI were written before that run.

## Task 1 · Image store and normalisation (req 8; D4; O1, O2)

- [x] Dependencies per O1. With (a): `image` with `default-features = false`
      and only the four formats, and `base64`, as direct dependencies of
      `workspace-engine`. Run `cargo deny check`; record the release build's
      time and binary-size change in the progress row.
- [x] New module `crates/workspace-engine/src/images.rs`: `ImageRef` and
      `ImageProvenance::{UserAttached, AgentCaptured}` (proposal §5.1, serde
      camelCase), `ImageError` with a user-readable message per refusal.
- [x] `sniff(bytes) -> Option<ImageFormat>` by leading bytes for PNG, JPEG,
      GIF and WebP. The extension is never consulted.
- [x] `normalise(bytes, provenance, caps) -> Result<Normalised, ImageError>`:
      refuse over the input cap before decoding; decode (GIF: first frame);
      downscale to the long-edge cap preserving aspect ratio; re-encode per
      O2; refuse if still over the encoded cap. `Normalised` carries the
      `ImageRef` and the original dimensions, so the UI can state a downscale.
- [x] `ImageStore` over `<data_dir>/images/`: `put(normalised) -> ImageRef`
      writes `<sha256>.<ext>` atomically through `shared_file::write_replacing`
      (no write when the hash exists); `read(&ImageRef) -> Result<Vec<u8>>`
      validates the hash as 64 lowercase hex and checks the stored bytes' hash
      before returning them.
- [x] O2's caps as constants in one place, with a comment pointing at context.md.
- [x] Tests (`tests/images.rs`): each format sniffed, and a PNG named `.jpg`
      sniffed as PNG; text, SVG, PDF and a truncated header refused by type; an
      oversize input refused before decoding; a 2880×1800 image downscaled to
      the long-edge cap with the original dimensions reported; an animated GIF
      yields one frame; the same bytes stored twice yield one file; a
      tampered stored file is refused on read; a non-hex or path-like hash is
      refused.

Files: `crates/workspace-engine/{Cargo.toml,src/images.rs,src/lib.rs,tests/images.rs}`,
`Cargo.lock`, `deny.toml` only if a licence needs adding (record why).
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test images`; `cargo deny check`.

## Task 2 · Capability, provider keys, combination rule and token rule (req 3, 4; D3; O3)

- [x] `Capability::ImageInput` (and its entry in `Capability::ALL`);
      `ProbeStep::ImageInput` with its `capability()` mapping. Until Task 3
      the probe records it `NotTested`; nothing runs.
- [x] `ModelProviderConfig.supports_image_input: Option<bool>` and
      `image_token_rule: Option<ImageTokenRule>` (O3), in the overlay struct,
      refused from repository scope in the provider-key list, and classified in
      `classify_overlay_fields!`. Built-ins per O3 (as recommended: `deepseek`
      sets the rule only, and no built-in declares support).
- [x] `ImageTokenRule::estimate(width, height) -> u64` for each variant, and
      the default from O3 when the rule is unset.
- [x] One engine function for the combination rule, e.g.
      `Config::image_input(provider, model) -> ImageInputPermission` with
      `Allowed { source: Observed | Declared, rule }` or
      `Refused { reason }`: observed allows; declared `true` and not observed
      unsupported allows; everything else refuses with a reason the UI can
      show as is (not declared and not tested; observed unsupported, with the
      probe's reason and date; inconclusive).
- [x] Tests: every row of the rule (observed; declared true + not tested;
      declared true + unsupported; declared false; not declared + not tested;
      inconclusive); repository-scope config setting either key is refused and
      reported like other provider keys; the overlay classification test sees
      both keys; each rule's estimate on fixed dimensions, including the tile
      rule's two scaling steps, the patch rule's rounding and 30,000-patch cap
      (OpenAI's guide gives 1024×1024 at multiplier 1.2 as 1,229 tokens), and
      the `max_tokens` cap.

Files: `crates/workspace-engine/src/{provider_capabilities.rs,provider_probe.rs,config.rs}`
and their tests (`tests/provider_capabilities.rs`,
`tests/repository_config_trust.rs`).
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test provider_capabilities --test repository_config_trust`;
`cargo nextest run -p workspace-engine --lib config::`.

## Task 3 · The probe's image step and calibration (req 3, 4; D3)

- [x] A checked-in synthetic probe image (two solid halves of distinct colours,
      small, under 1 KiB) included with `include_bytes!`, with its colours,
      dimensions and hash as constants and a test that they match the file.
- [x] `ProbeOptions { image: bool }` and a `probe_with_options` entry; `probe`
      keeps its signature and does not run the image step. The image step sends
      the fixed question with the probe image (Task 4's message shape, the
      embedded bytes supplied through the serialiser's image source) and
      records: answer naming both colours in order → `Observed`; HTTP error →
      `Unsupported` with the redacted, truncated reason; an answer without the
      colours → `Unsupported("the image was not seen")`; transport failure →
      `Inconclusive`.
- [x] Calibration on the profile: `image_calibration: Option<ImageCalibration
      { width, height, prompt_tokens_with_image, prompt_tokens_without }>`
      (`#[serde(default, skip_serializing_if = "Option::is_none")]`), the
      second figure from the same question without the image; absent when the
      provider reports no usage. Bump `PROBE_VERSION` if a stored profile's
      meaning changes (record the reasoning either way).
- [x] Whoever lands second — this task or #117 Task 5/6 — offers the image
      step to the user: `damaian provider-check --image` and a checkbox beside
      the provider editor's **Test** button, defaulting on when the provider
      declares `supports_image_input: true`. Record which one did it here and
      in #117's tasks.md. (#117 Task 5 did `--image` on 2026-12-24; the
      checkbox is left to #117 Task 6.)
- [x] Tests (`tests/provider_probe.rs`): the step is skipped by default and
      when not asked; each outcome above over the mock; the request carries
      exactly the embedded image and no other image; the calibration figures
      round-trip; one `#[ignore]` live test against O5's model
      (`deepseek-v4-flash` as recommended, or a local Ollama vision model).

Files: `crates/workspace-engine/src/{provider_probe.rs,provider_capabilities.rs}`,
the probe image file, `tests/provider_probe.rs`, `tests/provider_capabilities.rs`;
`crates/damaian-cli/src/main.rs` and the provider editor only if #117 Task 5/6
are already Done.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test provider_probe --test provider_capabilities`.

## Task 4 · Message shape, serialisation and estimates (req 3, 4, 5; D1, D2)

- [x] `ModelMessage.images: Vec<ImageRef>` with
      `#[serde(default, skip_serializing_if = "Vec::is_empty")]` and a
      `ModelMessage::user_with_images` constructor. Every struct literal gets
      the field.
- [x] The serialiser takes the image form: `Send(&dyn ImageSource)` reads
      bytes (the `ImageStore`, or the probe's embedded image) and writes the
      content array — the text as the first `text` part, then one `image_url`
      part with a `data:<mime>;base64,…` URI per image;
      `Estimate` writes a fixed short placeholder part per image. A message
      with no images is written exactly as today in both forms.
- [x] Every estimating caller (`request_preparation.rs`,
      `within_turn_compaction.rs`, `task_segments.rs`, the mock) uses
      `Estimate` and adds each image's rule estimate (Task 2). Only the
      adapter's send path uses `Send`.
- [x] A missing or tampered stored image fails the request with a clear
      error; it is never sent without the image.
- [x] Tests: text-only bodies byte-identical to a snapshot taken before the
      change, for a plain message, a tool-call message and a tool result; a
      message with two images serialises to the content array and the
      decoded payloads equal the stored files; each estimating caller is
      unaffected by image byte size and grows by the rule's estimate; a
      paused-turn file written before this task still loads; a missing image
      fails the send.

Files: `crates/workspace-engine/src/{model.rs,request_preparation.rs,within_turn_compaction.rs,task_segments.rs,images.rs}`
and tests.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --lib model::`;
`cargo nextest run -p workspace-engine` (the crate, since every request path
passes through here).

## Task 5 · Turn wiring: capability check, history, manifest, audit, export (req 3, 4, 7, 8; D7, D8, D10–D12; O4)

- [x] `ChatTurnOptions.images: Vec<ImageRef>` (serde default). The turn
      checks Task 2's permission for the active provider and model when it
      builds the request; refused fails the turn with the reason and sends
      nothing (D8). More images than O2's per-message cap are refused.
- [x] The images join the turn's user message and stay through every round
      (D7): bounding and within-turn compaction never remove them.
- [x] `message_appended` gains the references (serde default); a reloaded
      session returns them for the transcript.
- [x] `build_conversation` writes O4's placeholder for an earlier turn's
      images; workers, `edit.rs` and compaction summaries get the same
      placeholder text (D12).
- [x] Manifest: one row per image (provenance, dimensions, estimated tokens
      from the rule, marked estimated); the images' estimate counts in the
      request-size checks.
- [x] Audit `image_included` per image per turn: hash, bytes, dimensions,
      MIME type, provenance, session, task (D10).
- [x] Export (D11): Markdown adds the not-scanned sentence and lists each image
      by hash, dimensions and provenance; JSON adds `imagesNotScanned` and the
      references; neither contains bytes.
- [x] Tests (`tests/image_turn.rs` over `MockModelTransport`): a turn with an
      image sends it and records the event and audit; a refused model fails
      the turn with no request; a model switched to one without image support
      after attaching fails rather than drops; a three-round turn carries the
      image in every request; the next turn carries the placeholder and no
      image part; the manifest row and the estimate; export in both formats;
      no base64 in the session log, audit log or export.

Files: `crates/workspace-engine/src/{chat/,context_manager.rs,session.rs}` and
tests.
Checks: `cargo clippy -p workspace-engine --all-targets --locked -- -D warnings`;
`cargo nextest run -p workspace-engine --test image_turn`;
`cargo nextest run -p workspace-engine` (the crate);
`cargo run -p eval-harness -- run --tier deterministic`.

## Task 6 · Shell routes (req 1, 2, 3; D5, D9)

- [x] `POST /api/image` with raw bytes (pasted images): rejects a
      `Content-Length` over O2's input cap before reading the body; normalises
      and stores; returns the `ImageRef`, the original dimensions and the
      estimate for the active model.
- [x] `POST /api/image-from-path` (picker and drop): a local absolute path,
      read once, same normalisation.
- [x] `POST /api/image-from-diagnostic`: session, diagnostic and artifact
      index; resolves the artifact with `web_diagnostic_artifact_path`'s
      containment rule and stores it as `AgentCaptured`.
- [x] `GET /api/image?hash=…`: serves a stored image by validated hash with
      its stored MIME type.
- [x] Image permission for the active provider and model, in the payload the
      composer already reads for model settings or as its own route, with the
      refusal reason.
- [x] The turn routes accept `images` (newline-joined hashes) and resolve each
      through the store; an unknown hash fails the request.
- [x] Tests (`ds/src/tests.rs` or a new test file): each route's happy path; a
      URL given to the path route refused; an oversize upload refused without
      reading the body; a non-image refused by type; a diagnostic artifact
      outside `web-diagnostics/` refused; an unknown hash refused by the turn
      route; the permission payload for allowed and refused models.

Files: `crates/desktop-shell/src/{routes.rs,turn_api.rs,http.rs,browser_diagnostics.rs}`,
a new `crates/desktop-shell/src/image_api.rs`, tests.
Checks: `cargo clippy -p desktop-shell --all-targets --locked -- -D warnings`;
`cargo nextest run -p desktop-shell`.

## Task 7 · Desktop: attach, paste, drop, preview and screenshot inclusion (req 1, 2, 4, 5, 6; D6, D9; O6)

- [x] Attach popover: **Add image** beside **Add file**, disabled with the
      refusal reason as its tooltip when images are not allowed; the native
      picker filtered to the four formats.
- [x] Paste into the composer: an image on the clipboard goes to
      `/api/image`; text paste is unchanged.
- [x] Drop: image files go to `/api/image-from-path` (D9); other files are
      pinned as today; an image dropped while not allowed shows why and is not
      pinned.
- [x] Attachment chips: thumbnail, dimensions (and "downscaled from W×H"),
      estimated tokens marked estimated, provenance, remove; clicking opens the
      full-size viewer. Re-checked when the model changes, with the send
      button disabled and the reason shown while an attachment is not allowed.
- [x] First-use notice (O6) before the first image is attached, stating that
      Damaian cannot scan images for secrets; remembered as O6 decides.
- [x] Diagnostic card: a screenshot opens the full-size viewer, which alone
      offers **Include in next message** (O6, D6).
- [x] Transcript: user messages with images show thumbnails served by
      `/api/image`, opening full size, with **Include again** (O4).
- [x] Inspector: the image rows from Task 5, marked estimated.
- [x] Checked in the running app per Global constraints: paste, drop and picker
      with an allowed mock provider; the refused state; a screenshot included
      from a diagnostic card. Record what was checked in the progress row.

Files: `crates/desktop-shell/static/{app.js,index.html,style.css}`.
Checks: `node --check crates/desktop-shell/static/app.js`; `npm run lint:web`;
the manual inspection above.

## Task 8 · Documentation of the limitation and the keys (req 5, 7)

- [x] `docs/USER_GUIDE.md`: attaching images, which models accept them and how
      to find out (the probe), the cost shown, and in plain words that images
      are not scanned for secrets and that agent screenshots are sent only when
      the user includes them.
- [x] `docs/TROUBLESHOOTING.md`: "Add image is disabled", "the turn failed
      because the model does not accept images", where images are stored, and
      the redaction limitation.
- [x] `docs/CONFIGURATION.md`: `supports_image_input` and `image_token_rule`,
      including that repository configuration cannot set them.

Files: `docs/{USER_GUIDE.md,TROUBLESHOOTING.md,CONFIGURATION.md}`.
Checks: `typos`; `npm run specs:check -- --strict`.

## Task 9 · Live run, calibration and close-out (req 3, 4; O5)

- [x] The owner runs the ignored live probe test and the desktop flow against
      O5's provider: paste a synthetic image and ask about it; include a
      diagnostic screenshot. Record provider, model, outcome and the
      calibration figures in proposal §7, and whether the O3 rule matched the
      measurement within a quarter; if not, record the rule to declare for that
      model. (Done 2027-01-01 with DeepSeek `deepseek-v4-flash`; the rule did
      not match within a quarter, so `min_tokens` was added and the built-in
      `deepseek` rule is now `pixels_per_token 1600 min_tokens 184 max_tokens
      1024`; proposal §7.)
- [x] Close-out per AGENTS.md "When a spec becomes Done": this spec's status
      lines, README row and **What to build next**, `Depends on:` lines naming
      #54, CHANGELOG `Unreleased`, and `npm run specs:check -- --strict`.
- [ ] Add the CI record once the Quality workflow is green. The full gate has
      not run on this change yet.

Files: `docs/specs/54_image_input/`, `docs/specs/README.md`, `CHANGELOG.md`,
`docs/specs/117_provider_capability_validation/` (its §5.8 notes).
Checks: the ignored live tests run by hand; `scripts/quality-gate.sh fmt node lint typos deny`;
`npm run specs:check -- --strict`; the full gate on CI.
