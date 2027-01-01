# Feature Spec: Image Input

Status: Done (planned 2026-12-11 as a folder spec, started 2026-12-21, finished 2027-01-01; nine tasks in [tasks.md](tasks.md))
Order: 54 of 54
Plan: `docs/PLAN/03_phase_3_code_understanding.md`, Phase 3, Work
Package 9 (Should). That directory is local-only and not committed, so the
reference is a name rather than a link; this spec is self-contained. The code
survey, the decisions taken while planning (D1–D12) and the owner's decisions
(O1–O6, accepted as recommended on 2026-12-11) are in [context.md](context.md).
Depends on: [#26](../26_context_assembly/proposal.md) (the budget an image counts against)
— built (Done 2026-10-25); [#117](../117_provider_capability_validation/proposal.md)
(provider capability validation, Phase 1 WP3: the per-model capability slot,
the probe step list an image step joins, and the declared-or-observed rule of
its §5.8) — in progress, but #54 needs only its Tasks 1 and 2, and both are
Done (CI green), so this dependency is met. Everything else named below is a cross-reference, not a prerequisite.
Related spec sections: `ai_coding_assistant_specification.md` section 7.1 (chat
interface), section 7.10 (secret detection).
Related implementation specs:
[`12_web_app_troubleshooting`](../12_web_app_troubleshooting/proposal.md) (produces the
screenshot artifacts §1 is about; Done 2026-09-29, so §5.5 builds on its
shipped artifact record rather than coordinating a change to it),
[`26_context_assembly`](../26_context_assembly/proposal.md) (the budget and category an
image enters through),
[`27_context_inspector`](../27_context_inspector/proposal.md) (where a user sees what was
sent), [`44_composer_control_density`](../44_composer_control_density/proposal.md)
(owns the composer surface the attach control lives on),
[`53_session_search_and_export`](../53_session_search_and_export/proposal.md) (the export
path an image changes the guarantees of),
[`19_token_and_cost_accounting`](../19_token_and_cost_accounting/proposal.md)
(the accounting an image breaks the `len / 4` assumption of),
[`21_task_plan_progress_and_budget`](../21_task_plan_progress_and_budget/proposal.md)
(the per-task token ceiling two screenshots can reach).

## 1. Motivation

**Damaian takes screenshots it cannot look at.**

[Spec 12](../12_web_app_troubleshooting/proposal.md)'s browser diagnostics capture
screenshots and record them as `WebDiagnosticArtifact { kind, path, mime_type,
width, height }` on a `WebDiagnosticReport`. The model that asked for the
diagnostic receives the report text and a list of file references. The pixels —
the thing a screenshot is for — reach nothing. The agent is told a picture was
taken and where it lives, and then reasons about a rendering problem from prose.

The user's side is the same wall from the other direction. `ModelMessage`
carries `content: String`, nothing in `model.rs` or `chat/` touches images, and
the composer's attach control offers "Add file" and a disabled "Add folder —
coming soon". So the single most common way a person reports a front-end bug —
paste a screenshot of it — is not expressible. They describe the misalignment
instead, and the agent guesses.

This is the one remaining capability in this roadmap where Damaian has already
paid the cost of producing the data and gets none of the value.

It is Should-tier rather than Must-tier for one reason, and §5.3 is where it is
faced rather than avoided: **an image defeats `SecretScanner`.** A screenshot of
a terminal can contain an API key, and nothing in the redaction path can read a
pixel. The product's central promise about secrets meets a case it cannot keep,
and this spec's real work is deciding honestly what to say instead.

## 2. Current State

Surveyed 2026-12-11; [context.md](context.md) has the file and line references.

- **`ModelMessage.content` is a `String`.** `provider_message_json` writes it
  as a JSON string (or `null` beside tool calls). The OpenAI-compatible content
  array — a list of typed parts, some text, some image — is not constructed
  anywhere.
- **Earlier turns are flattened into text.** A chat turn is sent as one system
  message and one user message; `build_conversation` writes earlier turns into
  that user message as `role: content` lines, redacted and truncated. Only the
  current turn's agentic rounds are separate messages.
- **The request body is used twice.** `model_request_json` builds the body that
  is sent, and the same function's output length divided by four is the token
  estimate in request preparation, within-turn compaction and spec 103's task
  budget. A base64 image inlined there would be counted as text.
- **The request body is never redacted as a whole.** Redaction runs on the
  pieces before they are assembled (context items, the conversation, notes), so
  bytes added at serialisation pass no scanner.
- **Paused turns persist the built messages.** `PendingChatTurn` writes its
  `Vec<ModelMessage>` to `<data>/chat/pending/`, so a field added to
  `ModelMessage` is persisted and needs `#[serde(default)]`.
- **No image handling exists.** No image or base64 crate is a direct
  dependency; MIME types are chosen by extension; the only content sniffing is
  a NUL-byte binary check.
- **Diagnostic artifacts are references.** `WebDiagnosticArtifact` records a
  data-dir-relative path under `web-diagnostics/` and dimensions; the model is
  sent `kind: path (WxH)` lines. The transcript's diagnostic card shows the
  screenshot, fetched through `GET /api/web-diagnostic-artifact`.
- **The attach menu pins files, and so does a drop.** "Add file" opens the
  native picker and the composer's drag-and-drop accepts OS paths; both pin the
  file as context through `/api/context-file`. A dropped PNG is pinned as a
  context file and then excluded as binary when context is assembled. There is
  no paste handler. "Add folder" is disabled.
- **Token estimation assumes text.** Context items are estimated by byte ratios
  and the conversation by `len / 4`, which
  [spec 19](../19_token_and_cost_accounting/proposal.md) measured as running
  2.5–6.3% high on real text. Against an image it is not a poor estimate; it is
  unrelated to the quantity being estimated.
- **Capability is a per-model profile, and images are not in it yet.**
  [Spec 117](../117_provider_capability_validation/proposal.md)'s Tasks 1–3 built
  `Capability`, `Observation`, the per-(provider, model, base URL) profile in
  `<data>/provider-capabilities.json`, `CapabilityState` and the probe with its
  `ProbeStep` list. `Capability` has no image variant, and no provider in
  `config.rs` declares image support. DeepSeek's
  [model details](https://api-docs.deepseek.com/quick_start/pricing/#model-details)
  (checked 2026-12-11) list vision for `deepseek-flash` and not for `deepseek-v4-pro`,
  and names `deepseek-v4-flash` — the built-in's default model — as a legacy
  name still accepted for `deepseek-flash`. Images go in the OpenAI-compatible
  content array as `image_url` parts with a base64 `data:` URI, the shape §5.1
  plans. One provider, two models, one with images
  and one without, is exactly why the capability is per model (§5.2).
- **Redaction is centralised and text-only.** `SecretScanner` runs over strings
  on the way into the audit log, command output, and every display path.

## 3. Requirements

1. A user can attach an image to a turn by paste, by drop, and through the
   existing attach control.
2. A screenshot captured by [spec 12](../12_web_app_troubleshooting/proposal.md)'s
   diagnostics can be made visible to the model.
3. Image support is a per-model capability that is observed or declared, never
   assumed. Where the active provider and model cannot accept images, the
   attempt fails with a clear message and the image is not silently dropped
   from the request.
4. An image costs what it costs: it is counted against the context budget by a
   figure derived from the provider's own rule for images, never by `len / 4`,
   and it is labelled estimated.
5. **Damaian does not claim to redact an image.** The secret guarantee is
   restated honestly for this one case, and the design converts it into visible,
   informed consent rather than a promise it cannot keep.
6. **No image the user has not seen is ever sent.** An agent-captured screenshot
   is shown before it goes, because the user did not choose its contents.
7. An exported or searched transcript makes the presence of an image explicit,
   so [spec 53](../53_session_search_and_export/proposal.md)'s redaction notice is not read
   as covering something it cannot cover.
8. Every image sent is audited by hash, size, dimensions and origin — never by
   content.

## 4. Non-goals

- **Image generation, editing, or annotation.** Input only.
- **OCR.** §5.3 rejects it explicitly rather than by omission.
- **Reading images out of the repository as ordinary context.** An image enters
  because a user attached it or a diagnostic produced it, never because an
  indexer walked past a PNG.
- **Video, audio, or PDF.** PDFs are a recorded non-goal in the roadmap's
  deferred-work section and this spec does not reopen them.
- **Making images searchable.** [Spec 53](../53_session_search_and_export/proposal.md)
  searches text; an image is found by the message around it.
- **A second attachment surface.** [Spec 44](../44_composer_control_density/proposal.md)
  owns the composer's control row, and this extends the existing attach control
  rather than adding a control beside it.
- **Automatically attaching every diagnostic screenshot.** Requirement 6 makes
  that unsafe, and requirement 4 makes it expensive.
- **Images for workers, edit proposals or compaction summaries.** A worker
  receives its parent's prompt as text (spec 57); `edit.rs` builds its own
  request; a compaction summary is text. Each sees the text placeholder of
  §5.7, not the pixels.
- **Garbage collection of stored images.** Images stay under the data
  directory while any session can refer to them; pruning them is a follow-up
  (context.md).

## 5. Design

### 5.1 The message shape

`ModelMessage` keeps `content: String` and gains a list of image references:

```rust
pub struct ImageRef {
    /// SHA-256 of the stored bytes, lowercase hex; also the file name under
    /// `<data>/images/`. Never a repository path, and never a URL — see §5.4.
    pub hash: String,
    pub mime_type: String, // image/png, image/jpeg, image/webp or image/gif
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub provenance: ImageProvenance, // UserAttached | AgentCaptured
}

// on ModelMessage:
#[serde(default, skip_serializing_if = "Vec::is_empty")]
pub images: Vec<ImageRef>,
```

Keeping the string, rather than turning `content` into a list of parts, is
deliberate (D1): about seventy non-test call sites build messages through
`ModelMessage::user` and friends, and none of them carries an image. A message
whose `images` is empty serialises to exactly the body it does today —
byte-identical, asserted by test — because
[spec 49](../49_prompt_cache_accounting_and_reuse/proposal.md)'s prefix stability
depends on it. Only a user message that carries images serialises to the
content-array form: its text as the first `text` part, then one `image_url`
part per image with a `data:` URI.

The bytes are read and base64-encoded only when the body is built for sending.
A message holds references, so a paused turn's file under
`<data>/chat/pending/` holds hashes, not pixels.

**The estimator never sees base64 (D2).** Every caller that measures
`model_request_json(..).len() / 4` today would count a 1 MB image as 350,000
tokens. One serialiser therefore writes two forms. The estimating form, which
`model_request_json` returns, holds a short fixed placeholder, and
`estimate_request_tokens` adds the image's rule-based estimate (§5.6). The
sending form inlines the data URI, and only the adapter can write it, because
only it can fail: a missing or altered image fails the request before anything
is sent. `ModelRequest` carries the provider's token rule, so no caller that
measures a request can leave the images out.

**A large body is sent in pieces.** The body reaches `curl` as configuration on
stdin, and curl refuses a configuration line over 10 MB, which two or three
images near the cap exceed. A body over 4 MiB is split over several `json`
lines, which curl (7.82 or later) joins unchanged. It is never written to disk
and never appears in the process arguments.

### 5.2 Provider capability

Requirement 3 follows [spec 117](../117_provider_capability_validation/proposal.md)
§5.8, which supersedes this section's earlier declaration-only design (D3):

- **A per-model capability.** `Capability::ImageInput` joins spec 117's enum.
  Image support differs per model on OpenRouter and Ollama, so the observation
  is stored per (provider, model, base URL) in the existing profile.
- **A declaration.** `ModelProviderConfig` gains `supports_image_input:
  Option<bool>` (absent means not declared) and `image_token_rule` (§5.6). Both
  are provider keys, so both are refused from repository scope like every other
  provider key ([spec 34](../34_repository_config_trust_boundary.md)); the
  overlay classification names them explicitly.
- **The combination rule.** An image may be attached for a provider and model
  when the capability is **observed**, or **declared `true` and not observed
  unsupported**. Unknown is no; an observed `unsupported` overrides a
  declaration. One engine function answers this, and both the shell and the
  turn path call it.
- **A probe step that carries nothing of the user's.** `ProbeStep::ImageInput`
  sends one fixed synthetic image, checked into the repository, and asks a
  question only a model that saw it can answer (the two colours of its two
  halves, left then right). A rejected request is `Unsupported`; a wrong answer
  is `Unsupported` ("the image was not seen"), because a provider that quietly
  strips images is the case requirement 3 exists for; a failure that is not
  about the image (transport, rate limit, server error, exhausted balance, an
  answer cut off by its token ceiling) is `Inconclusive`. The step runs only
  when the provider declares `supports_image_input: true` or the user asks for
  it. It records a calibration figure: the image's dimensions and the
  provider-reported prompt tokens with and without it.

The original objection to probing — that the failure mode of guessing wrong is
a rejected request carrying the user's screenshot — does not apply to a
synthetic image.

Where the active provider and model do not allow images, the attach menu's
image entry is disabled with the reason, a paste or drop of an image says so,
and a turn cannot be sent with one attached. Requirement 3's "not silently
dropped" is the rule that matters: an image quietly removed from a request
produces an agent confidently answering a question about a picture it never
received, which is worse than a refusal. The turn path checks the rule again
when it builds the request and fails the turn rather than dropping the image,
because the model can change between attaching and sending.

### 5.3 The secret scanner cannot read an image

This is the section that decides whether the feature is safe, and its conclusion
is a limitation rather than a mechanism.

`SecretScanner` reads strings. A screenshot of a terminal showing
`export ANTHROPIC_API_KEY=sk-…`, an editor with a `.env` file open, or a browser
with a session token in a query string, is a byte array that no rule in
`secret_scanner.rs` can match. The moment images are accepted, the sentence "no
secret reaches the model, the logs, or a transcript unredacted" stops being true
in general.

Three responses, and this spec takes the third.

1. **Refuse images.** Keeps the guarantee, and is the status quo this spec
   exists to change.
2. **OCR the image, scan the text, redact or refuse.** Rejected on three
   independent grounds, any one sufficient. It needs a bundled OCR engine —
   `AGENTS.md` forbids a Node runtime dependency and a native model is a large
   binary for one feature. OCR is *lossy*: it misses rotated text, low contrast,
   and unusual fonts, so it would find most secrets and not all. And a guarantee
   that holds most of the time is worse than a stated limitation, because the
   user stops looking.
3. **Convert the guarantee into informed consent, and never send an unseen
   image.** Damaian states plainly, once, at the point of first use, that it
   cannot scan an image for secrets and that the user is responsible for what a
   picture contains. Nothing changes about the text path, which keeps its
   guarantee intact and unqualified.

The asymmetry in requirement 6 follows from this and is the part most likely to
be dropped in implementation: a **user-attached** image was chosen by the person
who is accountable for it, and its composer thumbnail opens full size; an
**agent-captured** screenshot was framed by Damaian — of a page the user may
not have been looking at, possibly showing a logged-in session, a token in a
URL bar, or a staging environment's data. It is included only from its
full-size view, by the user's click there (O6), before any of its bytes reach a
provider. There is no "always include screenshots" setting, for the same
reason [spec 48](../48_provider_limits_and_backpressure/proposal.md) refuses a remembered
model fallback: the risk is not repeatable, so consent cannot be either.

The bytes themselves never pass through `SecretScanner` either: base64 is
added after every scanned piece is assembled, and a test asserts the sent
payload decodes to the stored file. Running the scanner over base64 would not
find a secret in a picture; it could only corrupt the image by "redacting" a
run of high-entropy characters.

`docs/USER_GUIDE.md` and `docs/TROUBLESHOOTING.md` must both carry the
limitation in plain words. A user who believes redaction covers images will
paste one that a text message would have had cleaned.

### 5.4 What reaches the provider

| Rule | Value |
|---|---|
| Formats | PNG, JPEG, WebP, GIF (first frame), identified by their leading bytes, not the extension. Anything else is refused by type, not attempted |
| Source | A local file the user chose or dropped, a pasted image, or a diagnostic artifact under the data directory |
| **Never** | An image fetched from a URL, including one named by a fetched page ([spec 51](../51_external_reference_retrieval/proposal.md) §5.3 constraint 5 forbids sub-resource loading, and an image is a sub-resource) |
| Size | An input byte cap, a long-edge cap, an encoded byte cap and a per-message count cap (O2). A larger image is downscaled once, with the original and new dimensions shown; one that cannot be brought under the caps is refused |
| Storage | Written to `<data>/images/<sha256>.<ext>` after normalising, so the transcript is stable if the user moves or deletes the original, and the same image attached twice is stored once |
| Provenance | Recorded as user-attached or agent-captured, and shown as such in [spec 27](../27_context_inspector/proposal.md). The bytes cannot say it, so an empty `<sha256>.captured` file marks an image Damaian captured. The same pixels attached by the user as well stay "captured": that is the safe mistake |

Normalising — decode, take a GIF's first frame, downscale, re-encode — happens
once, in the engine, for every source (O1). The hash is of the stored, sent
bytes, so audit, the session log and the request all name the same thing.

The "never from a URL" row is a boundary worth stating rather than assuming.
Spec 51 lets a model name a URL to fetch as text; if an image could arrive the
same way, a fetched page could put bytes of its choosing into the model's
context by naming them — with none of spec 51's text-conversion, size or
redaction handling in the way. No engine function in this spec takes a URL,
and the shell's image routes accept bytes or a local path only.

### 5.5 Diagnostic screenshots

Requirement 2. `WebDiagnosticReport` already carries artifacts with a path and
dimensions, so the report needs no new field: the change is that an artifact of
kind `screenshot` becomes *offerable* to the model rather than only referenced.

The flow is deliberately not automatic (D6). A diagnostic returns its text and
its artifacts; the artifacts render in the transcript's diagnostic card; the
user opens a screenshot full size and chooses **Include in next message**; it
joins the composer's attachments with agent-captured provenance and goes with
the user's next message. A model that wants to look at the screenshot it just
requested says so in its answer, and the asking is answered by a person. A
running turn is never paused to wait for a screenshot.

[Spec 12](../12_web_app_troubleshooting/proposal.md) is Done (2026-09-29) and closed
without an image-input seam, so this spec works against what it shipped rather
than coordinating a change to it. Each screenshot is a `WebDiagnosticArtifact`
(`kind`, a data-dir-relative `path` under `web-diagnostics/…`, `mime_type`,
`width`, `height`) on the redacted report, persisted in the
`web_diagnostic_recorded` session event and read back through
`GET /api/web-diagnostic-artifact`, which only resolves paths inside
`web-diagnostics/`. Including one copies it through the same validation and
normalisation as any other image (§5.4), resolving its path with the same
containment rule; the include route takes the session, the diagnostic and the
artifact's index, not a path. It does not require the kind `screenshot`: a
server that lists bare paths gives no kind and the card shows its images all the
same, so the content decides. Spec 12 sends the model text only, so nothing there has
to be undone.

### 5.6 Cost

Requirement 4. Providers price images by a rule of their own — tiles or patches
derived from dimensions, a pixel count per token, or a capped figure — and `len / 4` over a base64
payload is not an approximation of it but a different quantity entirely, wrong
by an order of magnitude in either direction depending on the image.

So `ModelProviderConfig` carries `image_token_rule` beside
`supports_image_input`, and the estimate is computed from the stored width and
height by that rule (O3). In the config file the rule is written as the
formula's name and figures, optionally followed by a lower bound and/or a cap:
`pixels_per_token N`, `fixed N`, `patches MULTIPLIER` (at most three
decimals, held in thousandths so 1.2 is exact) or `tiles BASE PER_TILE`, each
optionally followed by `min_tokens N` and/or `max_tokens N` (with `min_tokens`
no greater than `max_tokens`); for example
`model_provider.deepseek.image_token_rule=pixels_per_token 1600 min_tokens 184
max_tokens 1024`. Both bounds clamp any formula's result; `min_tokens` exists
because DeepSeek charges a minimum for even a tiny image (proposal §7). The
tile rule's two scaling steps only shrink an image, never enlarge it, and round
a scaled side down, as OpenAI's guide states them (checked 2026-12-22). Unset,
the rule is `pixels_per_token 750`; the built-in `deepseek` provider sets the
calibrated rule above. The figure is labelled estimated, like any other
estimate, and where the provider reports usage
([spec 19](../19_token_and_cost_accounting/proposal.md)), the measured number
supersedes it as it does for text. The probe's calibration (§5.2) is the check
that the rule is right for a model: where the measured image tokens differ from
the rule's estimate by more than a quarter, the provider editor says so and
names the `image_token_rule` line to change.

The user-visible consequence is stated in the composer rather than discovered on
a bill: an attached image's thumbnail shows its estimated token cost before the
turn is sent, and the manifest the inspector shows has a row per image with the
same figure marked estimated. An image is frequently the most expensive thing in
a request, and [spec 21](../21_task_plan_progress_and_budget/proposal.md)'s
per-task ceiling can be reached by two screenshots, so the images' estimate is
counted in the request-size checks of spec 26 and spec 103 like any other part
of the request.

### 5.7 Turns, history, transcript, export and audit

**Within a turn** the images travel with the turn's user message through every
agentic round; within-turn compaction rewrites only tool results and never
removes them. **After the turn** the flattened history of later turns carries a
text placeholder — `[image: 1440×900 PNG, attached by you, not resent]` — and
not the pixels (O4). To show the model the same picture again the user
re-includes it from the transcript in one click. This keeps every later turn's
cost and prefix unchanged by an image the conversation has moved past. An
agent-captured image reads `captured by Damaian` instead of `attached by you`,
and is included again from its full-size view only (§5.3, O6).
The placeholder follows the message after any truncation, and is counted in the
conversation window. A conversation summary's material and quoted objective, and
the prompt that hands a plan to a worker, carry the same text. A one-shot edit
proposal has no conversation block, so it has no placeholder to carry.

**When the model does not accept images** the turn is refused before it creates
a session or a task, so nothing is recorded and nothing is sent, not even a
conversation summary call. The same check covers the per-message image cap and
malformed references. A turn that is already recorded and resumes on another
model (after a context review or another pause, or through an approved provider
fallback) is checked again; it ends `Failed`, with the reason as its last
message.

**A provider fallback is offered only where it can work.** While the turn's
messages carry images, a provider whose model does not accept them is passed
over and the next qualifying one is offered; the rule is asked about the model
the fallback would answer with. If none is left, the turn ends as it does with
no fallback configured, with the provider's error
([spec 56](../56_provider_fallback_consent/proposal.md) §5.2, §5.5). The check
at resume stays, because settings can change while the offer waits. Without
images the choice is unchanged.

**The composer never sends without its images.** A message to a running turn
and changes to a waiting plan carry text only, so while images are attached
both are refused with the reason, and text and images stay in the composer. A
turn that fails or is stopped gives its images back together with its prompt.

**A turn names its images by hash.** The shell's `/api/ask` and
`/api/ask-stream` take `images`, one hash per line, and rebuild each reference
from the store, so the client cannot misstate an image's size or origin; a hash
that is not stored fails the request before a session exists.

**In the manifest** the images are their own rows (`images`: reference, estimated
tokens, `estimated: true`), beside the conversation and system-prompt figures.
They are not part of `totalTokens`, which is the assembled text, and they do not
reduce the budget that text is packed into. The request-size checks (spec 26's
window share, spec 103's task budget) count them.

An image is part of the conversation: the session log's `message_appended`
event gains the image references (hash, MIME type, dimensions, bytes,
provenance), and the transcript renders each as a thumbnail that opens full
size, served from the image store by hash.

[Spec 53](../53_session_search_and_export/proposal.md)'s export is where requirement 7
bites. That spec's Markdown notice says the export was redacted and how many
redactions were made; an export containing an image must additionally say that
images are included and were **not** scanned — otherwise the notice reads as a
guarantee covering the one thing it cannot cover. A Markdown export names each
image by hash, dimensions and provenance and states this; a JSON export carries
the same references and an `imagesNotScanned` count, never the bytes. The count
is of attachments, so the same picture attached twice counts twice, and it is
present as 0 when there are none; the Markdown sentence appears only when there
are images.

Audit records an `image_included` event per image per turn: hash, byte size,
dimensions, MIME type, provenance, session and task. Never the content, and
never a derived description of it.

## 6. Acceptance Criteria

- An image is attached by paste, by drop and through the attach control, and
  reaches a provider and model whose image capability is observed or declared.
- A message carrying only text serialises to a request body byte-identical to
  today's — asserted by test, because [spec 49](../49_prompt_cache_accounting_and_reuse/proposal.md)'s
  prefix stability depends on it.
- No estimating call site counts an image's base64 as text: each uses the
  placeholder form and the rule's estimate — asserted by test.
- The combination rule allows an image only when the capability is observed,
  or declared `true` and not observed unsupported; unknown and observed
  unsupported refuse — asserted by test for each state.
- With a provider and model that do not allow images, the attach control states
  so and a turn carrying an image cannot be sent. No request is ever sent with
  an image silently removed — asserted against the constructed request,
  including a model change between attaching and sending.
- The probe's image step sends only the fixed synthetic image, runs only when
  declared or asked for, and records the calibration figure.
- An agent-captured screenshot is not included in any request until the user
  has opened it and included it — asserted by test, including that no
  configuration value can make inclusion automatic.
- An image is never loaded from a URL, including one named by fetched content.
- An unsupported format is refused by type rather than attempted, whatever its
  file extension says.
- An oversized image is downscaled with the downscaling stated, or refused.
- The sent payload decodes to the stored file: no scanner or other rewrite
  touches the bytes.
- The estimated token cost of an image is computed from its dimensions by the
  provider's rule, is shown before sending, and is labelled estimated.
- A later turn's history carries the placeholder, not the image.
- An export containing an image states that images were not scanned for
  secrets, in addition to [spec 53](../53_session_search_and_export/proposal.md)'s
  redaction notice.
- Audit records hash, size, dimensions and provenance, and no image content
  appears in any log.
- Neither new provider key can be set from repository scope.
- The image limitation appears in `docs/USER_GUIDE.md` and
  `docs/TROUBLESHOOTING.md` in plain words.
- Every quality-gate command from `AGENTS.md` passes (on CI).

## 7. Implementation Notes

- ~~Whether [spec 12](../12_web_app_troubleshooting/proposal.md) was still open enough to
  coordinate §5.5 additively, or whether this worked around a closed spec.~~
  Answered 2026-09-29: spec 12 closed first, and §5.5 now builds on its shipped
  `WebDiagnosticArtifact` and `web_diagnostic_recorded` record.
- ~~Whether to probe image support or only declare it.~~ Answered 2026-12-11:
  spec 117 §5.8 and D8 settled it — a synthetic-image probe step plus a
  declaration, combined by §5.2's rule.
- **The measured token cost and the rule (2027-01-01).** The owner ran the
  ignored live probe test and the desktop flow against the built-in `deepseek`
  provider with `deepseek-v4-flash`.
  - **Probe:** `probe_runs_against_a_real_provider` with the image step passed;
    the image capability was observed. The 256×256 synthetic test image cost
    **184 tokens**: 249 prompt tokens with the image, 65 without.
  - **Desktop flow:** **Test model** with images said **Image input:
    Supported** and "The test image cost 184 tokens." A pasted synthetic
    900×560 bar chart was described correctly (its heading, tallest bar and
    that bar's colour), and a browser diagnostic screenshot of 160×90 included
    from its full-size view with **Include in next message** had both shapes
    described correctly. Both images showed "~1,024 tokens, estimated" in the
    composer, because the built-in rule was then `fixed 1024`.
  - **Measured cost of the picture alone** (provider-reported prompt tokens
    with the image minus without), by stored dimensions:

    | Dimensions | Tokens |
    |---|---|
    | 64×64 | 184 |
    | 128×128 | 184 |
    | 256×256 | 184 |
    | 512×512 | 184 |
    | 640×480 | 206 |
    | 768×768 | 382 |
    | 1024×1024 | 652 |
    | 1280×800 | 642 |
    | 1568×400 | 392 |
    | 1300×1300 | 994 |
    | 1568×1568 | 994 |

    DeepSeek's guide documents resizing to about 1300×1300 and at most 1024
    tokens per image; the small sizes show a 184-token minimum.
  - **The O3 rule did not match within a quarter.** `fixed 1024` is more than a
    quarter away at every size but the two largest, and five times too high for
    a small picture.
    `ImageTokenRule` gained a lower bound, `min_tokens N`, beside
    `max_tokens N`, and the built-in `deepseek` rule is now
    `pixels_per_token 1600 min_tokens 184 max_tokens 1024`. Its estimates at
    the sizes above are 184, 184, 184, 184, 192, 369, 656, 640, 392, 1024,
    1024 — every one within 7% of the measurement, well inside a quarter. The
    provider editor now says, in plain words, when the measured test-image
    cost differs from the rule's estimate by more than a quarter, and names
    `model_provider.<id>.image_token_rule` as the line to change.
- **Whether any provider configured in this repository supports image input
  at all.** None of the built-ins declares `supports_image_input`. The live
  probe observed image support for DeepSeek `deepseek-v4-flash` on 2027-01-01,
  and its calibration figure is recorded above; `deepseek-v4-pro` was not
  tested, so support remains per model through the probe.
- **Checks and CI (2027-01-01).** Scoped local checks passed:
  `scripts/quality-gate.sh fmt node lint typos deny`; scoped clippy for
  `workspace-engine` and `desktop-shell`; `cargo nextest run -p workspace-engine
  --locked --test provider_capabilities --test repository_config_trust --test
  config_reference --test provider_probe` (131 passed, 3 skipped); the engine's
  `config::` library tests (12 passed) and the image tests `images`,
  `image_messages` and `image_turn` (47 passed);
  `cargo nextest run -p desktop-shell --locked -E 'test(provider_test_route)'`
  (12 passed); `npm run specs:check -- --strict`. The web lint needed an
  unrelated unused `taskOffersShown` variable in `app.js` removed. The
  workspace clippy and test suite are left to CI; the Quality workflow has not
  run on this change yet, so no CI record is claimed.
