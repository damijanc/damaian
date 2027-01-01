# Spec 54 context: survey, decisions and open questions

Background for [proposal.md](proposal.md). It records what the code offered on
2026-12-11, when spec 54 was revised into a folder spec and planned, the
decisions taken then, and the owner's decisions (O1–O6, 2026-12-11). Paths are relative
to `crates/`; `we/` is `workspace-engine/src/` and `ds/` is `desktop-shell/`.
Line numbers are as of that date; search for the names if they have moved.

## Survey: what exists today

### Model messages and the request body

- `ModelMessage` (`we/model.rs:48`): `role`, `content: String`,
  `tool_call_id`, `tool_calls`, `reasoning_content` (`#[serde(default)]`).
  Constructors `system`, `user`, `assistant`, `assistant_with_tool_calls`,
  `tool` (`:67–131`). About 186 constructor calls across `crates/`, about 69
  outside tests; five struct literals.
- `provider_message_json` (`:1644`) writes `"content":"…"` through
  `audit_escape_json`, or `"content":null` beside tool calls;
  `provider_messages_json` (`:1698`) and `model_request_json` (`:1707`) build
  the body. The curl transport passes it on stdin (`curl_config` `:776`).
- The same body's length is the token estimate in
  `request_preparation.rs:212/222`, `within_turn_compaction.rs:616–622`,
  `task_segments.rs:461` (spec 103's budget) and the mock (`model.rs:603`).
- Nothing redacts or logs the whole body. Redaction happens on the pieces:
  context items (`add_text`), the conversation (`build_conversation`) and
  notes. `MockModelTransport::send` keeps bodies in memory for tests.

### The turn path

- Client: `sendChatPrompt` (`ds/static/app.js:20080`) →
  `streamRequest("/api/ask-stream", …)` → form-encoded fields `repo`, `prompt`,
  `session_id`, `context_files` (newline-joined), optional `notice`, and
  `model_provider`, `model`, `reasoning_level`.
- Server: `Route::AskStream` (`ds/src/routes.rs:281`) → `handle_ask_stream`
  (`ds/src/turn_api.rs:21`) → `run_chat_request_with` (`:1349`) →
  `ask_with_session_with_options`. `parse_form` (`ds/src/http.rs:129`); the
  request reader caps only the header (1 MiB, `:39`), **not the body**.
- `chat/ask.rs` records the prompt as `task_created` (`:243`) and
  `message_appended` (`:333`, `we/session.rs:1418`).
- **History is flattened.** `read_conversation` (`session.rs:1671`) →
  `build_conversation` (`we/chat/prompt.rs:183`: sendable messages, window
  slice, `role: content` lines, redacted, truncated to 2,000 chars) →
  `build_model_prompt_with_conversation` (`:269`) → one system and one user
  message (`ask.rs:561–569`). Agentic rounds append assistant and tool
  messages to that vector.
- Within a turn, `bounded_messages` / `bounded_messages_preserving_safety`
  (`prompt.rs:339/448`) bound the vector; `compact_within_turn`
  (`we/within_turn_compaction.rs:339`) rewrites only `tool` bodies.
- Paused turns: `PendingChatTurn` (`we/chat/pending.rs:669`) persists
  `messages: Vec<ModelMessage>` and `turn_options` to
  `<data>/chat/pending/{proposal_id}.json`.
- Workers (spec 57) receive the parent's prompt as text through
  `SpawnRequest.prompt` (`ds/src/workers.rs:65`); no messages are passed.

### Context manifest and inspector

- `ContextItem` (`we/context_manager.rs:661`), `IncludedRef` (`:509`, built
  only by `from_item`), `ContextManifest` (`:606`), `ContextPlan` (`:716`).
  Item estimates by `TokenEstimate` byte ratios (`:353`); turn overhead at
  `len/4` (`prompt.rs:166`). Manifest items have no "estimated" label;
  `UsageSource { Measured, Estimated }` exists only on `TokenUsage`
  (`model.rs:178`).
- The inspector receives the manifest on the SSE `context` event
  (`ds/src/turn_events.rs:115`) and on session load
  (`ds/src/session_api.rs:161`); `renderContextPanel` (`app.js:4627`).

### Web diagnostics

- `WebDiagnosticArtifact { kind, path, mime_type, width, height }`
  (`we/web_diagnostics.rs:89`) on `WebDiagnosticReport` (`:98`), recorded by
  `run_and_record_web_diagnostic` (`we/chat/web_tools.rs:87`) as
  `web_diagnostic_recorded` (`session.rs:4191`); the model gets
  `kind: path (WxH)` lines (`web_tools.rs:120`).
- `handle_web_diagnostic_artifact` (`ds/src/browser_diagnostics.rs:24`) refuses
  absolute paths, paths outside `web-diagnostics/` and `..`, canonicalises and
  requires containment in `data_dir`; MIME by extension (`:289`).
- `renderWebDiagnosticCard` (`app.js:13428`) → `webDiagnosticScreenshot`
  (`:13388`) → `loadWebDiagnosticArtifact` (`:8625`, blob URL).

### Composer attach, drop and paste

- `#composer-attach-btn` opens a popover with `#attach-add-file-btn` and the
  disabled `#attach-add-folder-btn` (`ds/static/index.html:341–367`).
- "Add file" (`app.js:19363`) → Tauri `dialog.open` → `pinContextFilePaths`
  (`:5014`) → `/api/context-file` per path. `setupContextFileDragDrop`
  (`:5042`) receives OS paths from Tauri `onDragDropEvent` and pins them the
  same way. A pinned PNG is excluded later as binary
  (`we/file_access.rs:161`). No `paste` handler exists.
- `validate_context_files` (`ds/src/desktop_api.rs:215`) resolves with
  `allow_outside_root = true`, so a file outside the repository is accepted
  (follow-up below).

### Provider capabilities (spec 117 Tasks 1–3)

- `Capability` (`we/provider_capabilities.rs:35`, eight variants, `ALL`; a doc
  comment anticipates #54's image step), `Observation` (`:67`),
  `ModelCapabilityProfile` (`:180`, per provider, model and normalised base
  URL), `CapabilityState::{Declared, Observed, Unsupported, Unknown}` derived by
  `state(capability, declared: Option<bool>)` (`:202`). `declared` is the
  configured value when one exists, so `Some(false)` derives `Declared`
  ("as declared"); the caller reads the bool. No function implements spec 117
  §5.8's combination rule yet, and nothing outside the module calls `state`.
- `ProbeStep` (`we/provider_probe.rs:88`) mirrors `Capability`, `ALL`
  (`:101`), `capability()` (`:112`). `probe(provider, model, base_url,
  &mut transport, &Config)` runs every step and deliberately does not read
  `config`.
- Provider keys are refused from repository scope by the list in
  `ModelProviderConfigOverlay` (`we/config.rs:1395–1410`) and the exhaustive
  `classify_overlay_fields!` (`:4798`).

### Audit, export, budget

- `AuditLog::record(event_type, fields)` (`we/audit.rs:49`) redacts each value.
- Export (`we/session.rs:5570`): Markdown appends "This export was redacted:
  N secret(s) removed." (`:5748`); JSON carries `redacted` and
  `redactionCount` (`:5727`).
- Spec 21's ceiling `agent_max_task_tokens` compares spend so far
  (`we/chat/agentic_turn.rs:484–495`); spec 103's `authorize_task_request`
  (`we/task_segments.rs:447`) sizes the next request by `len/4`.

### Dependencies

- `sha2` is a direct dependency of `workspace-engine`. `base64` (0.22),
  `png` and `infer` are in `Cargo.lock` only through Tauri and reqwest; no
  workspace crate depends on them directly. `image` is not in the lock file.
- UI preferences live in `localStorage` (for example
  `damaian:dismissedWorkers`, `app.js:11703`).

## Decisions taken while planning

**D1 — `ModelMessage` keeps `content: String` and gains `images`.** Turning
`content` into a list of parts would touch about seventy call sites for no
behaviour, and every one of them is text. An `images: Vec<ImageRef>` field with
`#[serde(default, skip_serializing_if = "Vec::is_empty")]` keeps old paused-turn
files readable and keeps text-only bodies byte-identical.

**D2 — The serialiser takes the image form as an argument.** Sending inlines a
`data:` URI; every estimating caller gets a fixed placeholder and adds the
rule's estimate. Without this, one screenshot would be counted as hundreds of
thousands of tokens by request preparation, within-turn compaction and spec
103's budget, and would trip every one of them.

**D3 — Spec 117 §5.8 replaces the old declaration-only §5.2.** Per-model
`Capability::ImageInput`, a synthetic-image probe step, the declaration and
the combination rule. `supports_image_input` is `Option<bool>` so "not
declared" and "declared false" stay distinct, matching how `state()` reads a
declaration.

**D4 — One normalising path, in the engine.** Paste, drop, picker and
diagnostic screenshots all reach the same engine function that sniffs the
type, decodes, downscales, re-encodes and stores by hash. The hash is of the
stored bytes, so audit, the session log and the request agree.

**D5 — No image route accepts a URL, and the upload route caps its body.** The
shell's routes take raw bytes (paste) or a local path (picker, drop) or a
diagnostic reference. The HTTP reader caps only headers today, so the upload
route enforces O2's input cap itself before reading the body.

**D6 — Screenshots go through the composer; a turn never pauses for one.**
"Include in next message" in the full-size view adds the screenshot to the
composer's attachments. No tool lets the model request inclusion, and no
pending-turn state is added: a model that wants to see a screenshot says so and
the user decides on the next message.

**D7 — The images stay with the turn's user message for every round.** The
bounding of the message vector already keeps that message; a test pins that
an image survives a multi-round turn and within-turn compaction.

**D8 — The turn path checks capability again and fails rather than drops.**
The model can change between attaching and sending. If the combination rule no
longer allows images when the request is built, the turn fails with the
reason and nothing is sent.

**D9 — A dropped or picked image goes to the image flow, not context
pinning.** Pinning a PNG only produces a "binary" exclusion later. When images
are not allowed for the active model, the drop says why instead of pinning.
Non-image files keep today's behaviour.

**D10 — Audit and session records carry references.** `image_included` per
image per turn; `message_appended` gains the references. Neither ever holds
bytes or a description.

**D11 — Export says images were not scanned.** Markdown adds a sentence beside
the redaction notice; JSON adds `imagesNotScanned` (the count) beside
`redactionCount`.

**D12 — Workers, edit proposals and compaction summaries see the placeholder.**
Only the chat turn path sends pixels in this spec.

## Decisions for the owner

Decided on 2026-12-11: the owner accepted every recommendation below (O1–O6)
as written. Each **Recommendation** is now the decision.

**O1 — How are images decoded and downscaled?**
(a) the `image` crate with default features off and only `png`, `jpeg`, `gif`
and `webp` (pure Rust, MIT OR Apache-2.0), plus `base64` as a direct
dependency; (b) a canvas in the webview, which has the pixels only for pasted
images, so picked and dropped files would round-trip through the shell; (c) no
decoding: parse dimensions from headers and refuse anything over the caps.
*Recommendation: (a).* A Retina screenshot is 2880×1800 and would exceed any
sensible cap, so (c) refuses the common case; (b) splits one rule across two
languages and cannot be unit-tested in Rust. The cost is build time and binary
size, to be measured in Task 1. Affects Tasks 1, 6 and 7.

**O2 — What are the caps?**
*Recommendation:* input file ≤ 20 MiB; long edge downscaled to ≤ 2048 px;
encoded ≤ 5 MiB (a PNG still over it after downscaling is re-encoded as JPEG
at quality 85, else refused); at most 4 images per message. 2048 px is the
largest edge the common vision APIs keep, and 5 MiB is the smallest per-image
limit among them. Affects Tasks 1, 6 and 7.

**O3 — How is the image-token rule written?**
`image_token_rule` as one of `pixels_per_token = N`, `fixed = N`, and the two
OpenAI rules, written with their figures as parameters because they differ per
model (OpenAI's [models](https://developers.openai.com/api/docs/models/all) and
[images and vision](https://developers.openai.com/api/docs/guides/images-vision)
pages, checked 2026-12-11):
- `patches { multiplier }` — current models: `ceil(w/32) × ceil(h/32)` patches,
  times the model's multiplier (1.2 for the current GPT-5.x and GPT-6 models),
  rounded up; at most 30,000 patches per image;
- `tiles { base, per_tile }` — older models: fit within 2048 px, scale the
  short side to 768 px, count 512 px tiles (`gpt-4o`/`gpt-4.1` 85 + 170,
  `gpt-5.1` 70 + 140, `o1`/`o3` 75 + 150).

OpenAI also resizes an image to a detail-level limit before counting, which
only lowers the count, so computing on the stored dimensions errs high.
Add `max_tokens = N` as an optional cap on any variant: DeepSeek documents
that it resizes an image to about 1300×1300 and counts at most 1024 tokens per
image, with no public formula below the cap.
*Recommendation:* that enum with the cap; when support is declared or observed
and no rule is set, use `pixels_per_token = 750`, which estimates higher than
the tile rule for screenshot-sized images, so the estimate errs towards the
budget (it is above the 1.2-per-patch rule's roughly 853 pixels per token too).
The 2026-12-11 decision named a single fixed `openai_tiles` rule; it was
refined the same day into the two parameterised OpenAI rules above, after
OpenAI's pages showed the 85 + 170 figures apply only to older models. The
built-in `deepseek` provider sets `image_token_rule = fixed 1024`
(its documented upper bound) but does **not** declare `supports_image_input`,
because the declaration is per provider and `deepseek-v4-pro` does not accept
images; the probe observes `deepseek-flash`. No other built-in sets either.
**Changed 2027-01-01 by the live calibration (proposal §7):** `fixed 1024`
missed the measurements by more than a quarter, so `min_tokens` was added in
the style of `max_tokens` and the built-in is now `pixels_per_token 1600
min_tokens 184 max_tokens 1024`, which matches every measured size within 7%.
Affects Tasks 2, 3 and 5.

**O4 — Do later turns resend an image?**
*Recommendation: no.* Later turns carry a placeholder and the user re-includes
the image in one click. Resending would put every earlier image into every
later request's cost, and history is flattened into text, so resending means
restructuring how history is sent. Affects Task 5.

**O5 — Which vision provider and model is the live run on?**
DeepSeek's [model details](https://api-docs.deepseek.com/quick_start/pricing/#model-details)
and [vision guide](https://api-docs.deepseek.com/guides/vision/) (checked
2026-12-11) list vision for
`deepseek-flash`, name `deepseek-v4-flash` (the built-in default) as a legacy
name still accepted for it — the old model is retired and such requests are
served by `DeepSeek-V4.1-Flash-1017` at the Flash price — and list no vision
for `deepseek-v4-pro`. The
vision guide documents the `image_url` content part with a base64 `data:`
URI, JPEG/PNG/GIF/WebP detected from content, 32 MiB per image, 8192 px per
side, an optional `detail` field, and token counting by dimensions capped at
1024 per image.
*Recommendation:* `deepseek-v4-flash` through the built-in provider, with its
key already in the Keychain; it reports usage, so it gives the calibration
figure. Send no `detail` field (the default, `auto`, keeps the original). A
local Ollama or an Ollama Cloud vision model is the fallback. Affects Tasks 3 and 9.

**O6 — How strict is "shown before sent"?**
The original §5.3 said every image is shown at full size before the turn is
sent. *Recommendation:* for a user-attached image the composer thumbnail is
enough (the user chose it, and the thumbnail opens full size); an
agent-captured screenshot can be included only from its full-size view. The
first-use notice is shown once, before the first image is attached, and
remembered in `localStorage` like other UI state; the attach entry's tooltip
always carries the one-line limitation. Affects Tasks 7 and 8.

## Follow-ups this spec creates

- **Read a provider's published image support.** Some providers say which
  models take images: on Hugging Face a model must be tagged
  `image-text-to-text`
  ([list](https://huggingface.co/models?pipeline_tag=image-text-to-text&sort=trending),
  checked 2026-12-11), and only the models on its
  [inference models](https://huggingface.co/inference/models) page can be
  called without hosting the model yourself. OpenRouter's models endpoint,
  which #117 Task 3 already reads for limits, lists each model's input
  modalities. Damaian has no Hugging Face provider yet; the owner plans to add
  one later (2026-12-11). Until then a user who points a provider at one
  declares `supports_image_input` by hand and the probe confirms it. A later
  task could show the published claim in the provider editor as a hint
  beside the probe's result. It stays a hint: it does not enable images, so
  the combination rule (proposal §5.2) is unchanged.

- **Image store pruning.** `<data>/images/` grows with every attached image
  and nothing removes one. A later spec decides retention against session
  deletion and export.
- **Context files outside the repository.** `validate_context_files` accepts a
  pinned file outside the repository root. Unrelated to images; to be recorded
  in the local observations file and decided there.
- **The built-in DeepSeek model name is the legacy one.** DeepSeek now
  documents `deepseek-flash` and accepts `deepseek-v4-flash` as a legacy name;
  the built-in default and the limit tables in `config.rs` use the legacy
  name. Not an image question; to be recorded in the local observations file.
- **Request bodies are uncapped in the shell.** Only the image upload route
  gains a cap here (D5); other routes keep reading bodies of any size.
