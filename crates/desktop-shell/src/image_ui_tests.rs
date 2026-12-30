//! Spec 54 Task 7 (`docs/specs/54_image_input/proposal.md` §5.3, §5.5, §5.7):
//! images in the composer. As for the other assertions about `app.js`, these
//! read its source, for the parts that hold a promise; the states themselves
//! were driven on the inspection harness.

use super::tests::app_js_function;

fn count(needle: &str) -> usize {
    super::APP_JS.matches(needle).count()
}

/// O6: a screenshot Damaian took is included only from its full-size view, and
/// there only once the picture is on screen.
#[test]
fn a_screenshot_is_included_only_from_its_full_size_view() {
    assert_eq!(
        count("imageFromDiagnostic("),
        2,
        "the function and the full-size view's button"
    );
    let card = app_js_function("webDiagnosticScreenshot");
    let viewer = card.find("openImageViewer({").expect("the viewer");
    assert!(
        viewer < card.find("imageFromDiagnostic(").unwrap(),
        "{card}"
    );

    let view = app_js_function("openImageViewer");
    assert!(view.contains("includeButton.disabled = true;"), "{view}");
    let loaded = view.find("if (!(await load(picture)))").expect("the load");
    assert!(
        loaded
            < view
                .find("if (permission.allowed) includeButton.disabled = false;")
                .unwrap(),
        "{view}"
    );

    // A sent message offers one-click inclusion for the user's own images only.
    let message = app_js_function("appendMessageImages");
    let own = message
        .find(r#"if (image.provenance === "userAttached")"#)
        .expect("the provenance check");
    assert!(own < message.find("attachImages(").unwrap(), "{message}");
}

/// Global constraint "no silent drop": a request that carries text only is
/// never made while images are attached, and a failed turn gives them back.
#[test]
fn attached_images_are_never_left_out_of_a_message() {
    let send = app_js_function("sendChatPrompt");
    for (guard, request) in [
        (
            r#"textOnly("A message to a running turn")"#,
            "sendSteeringNote(",
        ),
        (
            r#"textOnly("An answer to a plan")"#,
            "declinePendingPlanWithChanges(",
        ),
        ("composerImageProblem()", "streamRequest("),
        ("!images.length &&", "proposePatchFromChat("),
    ] {
        let guarded = send.find(guard).unwrap_or_else(|| panic!("{guard}"));
        assert!(guarded < send.find(request).unwrap(), "{guard}");
    }
    assert!(send.contains("restoreComposerImages(imageDraft, images)"));
    assert_eq!(count("sendSteeringNote("), 2);
    assert_eq!(count("declinePendingPlanWithChanges("), 2);
}

/// O6: every way to attach passes the permission check and the first-use
/// notice before anything is stored, because all go through one function.
#[test]
fn every_attachment_passes_the_permission_check_and_the_notice() {
    let attach = app_js_function("attachImages");
    let permission = attach.find("await refreshImagePermission()").unwrap();
    let notice = attach.find("await confirmImageNotice()").unwrap();
    let store = attach.find("await source()").unwrap();
    assert!(permission < notice && notice < store, "{attach}");
    assert_eq!(count("draft.images.push("), 1);
    assert!(app_js_function("applyChatModelOptions").contains("refreshImagePermission()"));
}

/// Text on the clipboard pastes as before, also with a picture beside it.
#[test]
fn a_text_paste_is_left_to_the_browser() {
    let images = app_js_function("clipboardImages");
    assert!(
        images.contains(r#"data?.getData("text/plain")"#),
        "{images}"
    );
    let handler = super::APP_JS
        .split_once(r#"addEventListener("paste""#)
        .expect("the paste handler")
        .1;
    assert!(
        handler.find("if (!files.length) return;").unwrap()
            < handler.find("event.preventDefault();").unwrap()
    );
}
