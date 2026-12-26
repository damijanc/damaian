# Spec 119 context: causes and decisions

Background for [proposal.md](proposal.md): what the code did on 2026-12-24, and
the decisions taken while specifying. Names rather than line numbers are given;
search for them.

## The rehearsal's problems and their causes

Numbers are those of
[spec 37 §7](../37_pull_request_creation/proposal.md), *Problems found*.
Problems 0, 17 and 18 were fixed on 2026-12-09. Causes marked *read* come from
the code and were not reproduced in the running app.

| # | Problem | Cause | Requirement |
|---|---|---|---|
| 1 | No **Create PR…** before a first message | `createPrAction` returns `null` with no session, as `commitAction` does (spec 91) | Non-goal; documented |
| 2 | An edited body with a secret shows no warning | `secretFindings` comes from the composed draft only | 9 |
| 3 | The refusal is invisible | `.delivery-error` is the last element of the scrolling `.delivery-panel-body` | 4 |
| 4 | The override cannot be reached | `secretOverride.hidden` is set only from the draft's `secretsRequireOverride` | 9, 10 |
| 5 | Commits listed as siblings, git output on one line, stale controls when done | `deliveryPushLines` returns one flat list; `.delivery-push-result` collapses white space; the footer is static | 5, 6, 8 |
| 6 | The check's result vanishes on redraw | The result lives only in the card's DOM, and `loadSession` rebuilds the card from `recoveredTasks` (*read*) | 13, 14 |
| 7 | A resolved card stays actionable | An inspection never settles the task (spec 37 §5.5) | 13 |
| 8 | No sign that creation is running | `setBusy` only disables buttons | 3 |
| 9 | Actions do not look clickable | `.app-dialog-btn` has no border on a similar background; the check is `.btn-quiet` | 2, 15 |
| 10 | A finished dialog offers only **Cancel** | Static footer | 5 |
| 11 | A resolved card returns after a restart | The task is still non-terminal, so the next sweep recovers it again | 13 |
| 12 | Settings does not see delivery's use of a server | `McpPullRequestTransport::open` uses `McpClient` and skips `McpRuntime`'s health and inventory writes | 16 |
| 13 | *Command* fields shown for a remote server | `.mcp-stdio-fields { display: grid }` beats `[hidden]`; `updateMcpTransportFields` itself is right (*read*) | 17 |
| 14 | The tool list jumps to the top | `setMcpToolSetting` → `refreshMcpPanel` → `renderMcpServerList` replaces every child | 18 |
| 15 | The model's card shows no progress | Its click handler awaits `/api/delivery-status` with no visible change | 12 |
| 16 | The Body box is three lines tall and opens at the end | `.app-dialog-input { height: 36px }` overrides `rows="14"`, leaving the `textarea` minimum of 78px; the caret sits at the end after `value` is set (*read*) | 7 |

## What already holds and must keep holding

- `/api/push` needs `approval=push` and `/api/pull-request` needs
  `approval=pull_request`; each takes the exact prepared `write` back.
- A secret refusal leaves the record `prepared`, so the same preparation can be
  tried again. A creation that was sent and failed leaves it `failed`, and only
  a new preparation can follow.
- `find` runs before every creation, so preparing again after a failure is the
  duplicate check.
- `the_delivery_dialog_keeps_push_and_publication_approvals_separate` reads the
  text of `showCreatePrDialog`. It needs the approvals, the exact records and
  the changes-by-area list to stay in that function.
- `the_recovery_card_inspects_a_delivery_without_settling_it` asserts the rule
  this spec replaces. Task 1 rewrites it.
- The inspection harness (`serves_the_ui_for_manual_inspection`) already has two
  delivery repositories with a bare remote and a fake `gh`
  (`delivery_harness_repositories`).

## Decisions

Owner, 2026-12-24:

- **O1. A guided dialog** (approach B), not patches or conversation cards.
- **O2. The guided dialog goes into the style guide.**

Proposed to the owner with the approaches on 2026-12-24; the owner chose the
approach without objecting to them:

- **D1. A clear recovery answer closes the task** and leaves a record; an
  unclear one keeps the card. This changes spec 37's rule that a check never
  settles.
- **D2. The secret override covers only the visible text,** so an edit clears
  it.
- **D3. Create PR… stays hidden without a session,** and the guide says so.
- **D4. The MCP settings fixes are one task of their own.**

Taken while writing, for the owner to check:

- **D5. `none_found` and `not_landed` settle as failed,** not cancelled: the
  act was approved and did not happen, and nobody called it off.
- **D6. Delivery records the tool listing, never MCP health.** The repo bar's
  background read could otherwise latch a server as Failed, or clear a latch
  that spec 33 leaves to the user.
- **D7. The check becomes the recovery card's filled button.** It is a read and
  the likeliest next step. The terminal choices stay quiet, in the menu.
- **D8. A failed push or creation gets Check and prepare again** in the dialog.
  The rehearsal did not ask for it, but today the dialog's only next click there
  is one the engine always refuses.
- **D9. No free navigation between steps.** Target is reached again only by
  **Back** before the push, or when the engine refuses the base.
- **D10. A mistyped base is corrected after the push,** by returning to Target,
  rather than checked before it. Checking first would change the engine's push
  preparation; returning costs one click and pushes nothing twice.
- **D11. `never_sent` is a definite outcome,** so a crash just before the
  request does not leave a card that can only answer with an error.

The last two, and the present form of D6 and D8, came from a fresh reader's
check of this spec against the code on 2026-12-24.

## Known limit

When the model proposed the pull request and its creation was then interrupted,
adopting it settles the interrupted task but not the model's card, which still
waits. Its dialog opens on **Done** and shows the existing pull request; the
user closes the card with **Close without a pull request**, whose wording is
then wrong. It needs a third settlement outcome and is left out.
