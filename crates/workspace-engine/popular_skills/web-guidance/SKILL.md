---
name: web-guidance
description: Use before writing or changing HTML, CSS or browser JavaScript, such as layout, forms, dialogs, menus, animation, accessibility, page speed or passkeys.
version: 1.0.0
modes: [ask, plan, code, review]
tools: [use_skill, read_file, search_content]
network: none
memory: none
completion: The guides that fit the task were read before the code was written or judged, their fallbacks are in place for features not every browser has, and the answer names the guides used.
---
# Web guidance

The web platform moves faster than what you remember of it. This skill holds
current guides for HTML, CSS and browser JavaScript. Read the ones that fit
**before** you write or judge code, and before you add a dependency for something
the browser can do.

Not for server code, build tools or tests.

## Work with the guides

1. **Name the thing in web platform terms.** "Ask before deleting" is a dialog,
   "pick a date" is a form field, "it jumps while loading" is layout stability.
2. **Pick from the list below,** by name: usually one guide for the exact case, and
   the one its topic is named after when you build something larger. Two or three are
   enough. Each is long, and reading many leaves less room for the work.
3. **Read each with `use_skill`:** this skill's name, and `file` set to
   `guides/<topic>/<name>.md`. If the answer says that more lines follow, read on
   from the `offset` it gives before you rely on the guide. Guides name other guides
   by the same kind of path; follow one only if the task needs it.
4. **If no guide fits, say so** and go on without one. Do not stretch one that is
   about something else, and never quote a guide you have not read in this task.
5. **Check your result against the guide** before you finish: what it says to do,
   what it says not to do, and its fallbacks.

## Fit them to the project

- **The project comes first.** Follow its framework, its components and its own
  rules, such as those in `AGENTS.md`. The guides use plain HTML, CSS and
  JavaScript; keep the platform feature and write it the project's way.
- **Browser support.** A feature that is "Baseline Widely available" needs no
  fallback. For anything newer, use the guide's fallback, unless the project or the
  user says which browsers count. An app in a fixed webview, such as Tauri or
  Electron, has only that one to support.
- **A polyfill or a library is a new dependency.** Ask the user before you add one,
  and prefer the guide's fallback without one.
- **In a framework:** keep `window` and `HTMLElement` out of server rendering, make
  IDs and anchor names unique per instance, and call methods such as `showModal()`
  through a reference to the element. If the types do not know a new attribute, cast
  it rather than leave it out.
- **Do not add what was not asked for.** A guide shows everything a component can do.

In your answer, name the guides you used in one line.

## The guides

<!-- guide list -->
- **accessibility**: accessibility, accessible-error-announcement, accessible-generated-content, respect-os-text-scale
- **css**: css, animate-to-intrinsic-sizes, atrule-support-conditionals, calculate-with-intrinsic-sizes, child-state-based-styling, content-based-styling, css-layout, design-token-reactivity, dynamic-sibling-styling, fluid-scaling, individual-transform-properties, overflow-clipping-control, reduce-style-repetition, responsive-design, selector-atrule-combinations, size-aware-styling, style-parent-with-has, usage-aware-component-variations
- **forms**: forms, animated-select-picker, autofill-address-form, autofill-highlight-inputs, autofill-payment-form, autofill-sign-in-form, autofill-sign-up-form, brand-consistent-forms, branded-select-styling, custom-select-picker-layouts, form-fields-automatically-fit-contents, ime-safe-enter-submit, rating, required-field-feedback, rich-media-picker, select-menu-interaction, slider, sms-otp-form, switch, validate-input-after-interaction
- **html**: html, accessible-web-components, custom-elements, form-associated-custom-elements, prerendering-custom-elements, shadow-dom, styling-web-components, web-components
- **js**: js, calculate-event-differentials, capture-location-agnostic-data, coordinate-global-events, sort-high-precision-timestamps, support-global-calendar-systems
- **performance**: performance, batch-analytics-events, break-up-long-tasks, calculate-total-foreground-time, conditional-async-dependencies, custom-ml-model-inference, data-parallel-computation, defer-rendering-heavy-content, defer-work-until-scroll-ends, deliver-optimized-decorative-images, deprioritize-background-fetches, detect-initial-visibility-state, efficient-background-processing, faster-spa-view-transitions, flicker-free-client-side-ab-testing, full-session-analytics, identify-heavy-scripts, identify-inp-causes, improve-next-page-load-performance, interaction-paint-timing, interactions-in-complex-layouts, large-scene-rendering, lazy-load-video-and-audio, optimize-image-priority, optimize-preload-priority, optimize-script-priority, out-of-order-html-streaming, resolution-optimized-pseudo-elements, schedule-tasks-by-priority
- **privacy**: privacy
- **pwa**: install-web-app, migrate-web-app-origin
- **security**: security, client-side-encryption, digital-signatures, local-network-access, passkey-authentication, passkey-conditional-create, passkey-management, passkey-reauthentication, passkey-registration, passkeys, quick-sign-ins, restrict-outbound-connections, sanitize-untrusted-html, secure-external-subresources, trusted-types, validate-origins, verify-email-ownership
- **ui-atoms**: carousel-slide-effects, component-specific-light-dark-theme, icons, position-aware-tooltips, pull-to-reveal, responsive-table, scroll-position-aware-elements, scroll-progress-indicator, scrollability-affordance-hints, shrinking-header-on-scroll, single-line-overflow, state-aware-sticky-headers, viewport-aware-dropdowns
- **ui-behaviors**: 2d-panning, anchor-positioning-tab-underline, animate-element-entry-exit, animate-to-from-top-layer, carousel-snap-highlights, consistent-cross-document-transitions, cross-document-transitions, custom-button-actions, declarative-dialog-popover-control, directional-navigation-transitions, drag, drag-and-drop, dynamic-sibling-animations, dynamic-sort, group-element-transitions, highlight-text-ranges, interactive-content-reveal, interest-triggered-action-previews, light-dismiss-a-dialog, motion, move-dom-element-without-losing-state, parallax-scroll-effects, persistent-top-layer-ui, physics-based-easing, platform-controls-dismiss-dialog, prevent-page-scroll-under-modal-dialog, same-document-transitions, scoped-component-transitions, scroll-completion-effects, scroll-entry-exit-effects, scroll-snap-realtime-feedback, scroll-snap-state-sync, scroll-target-on-load, scrollytelling, search-hidden-content, sortable-table, spatial-navigation, swipe-to-remove, swipe-to-reveal
- **ui-components**: accordion, app-menus, breadcrumbs, card, carousel, checkbox, context-menu, copy-button, dark-mode-toggle, dialog, hovercard, menu, navbar, navigation-drawer, persistent-app-tours, persistent-toast-notifications, progress, progress-ring, scrollspy, skeleton, spinner, stack-drill-down, tabs, toolbar, tooltip
- **user-experience**: content-first-noise-reduction, form-factor-adaptation, natural-interactions
- **visual-design**: adapt-scrollbar-to-contrast-preferences, apply-webgl-shaders, browser-ui-theming, color, complex-shapes, contrast-color, custom-text-decorations, customize-scrollbar-color-and-thickness, dark-mode, element-shape, equal-width-text-lines, export-html-media-from-canvas, expose-canvas-content-to-browser-features, improve-text-layout-and-legibility, interactive-content-in-3d-scenes, precise-text-alignment, shaped-cutouts, teaser, typography, visual-effects, visually-stable-font-fallbacks, visually-stable-mixed-fonts, visually-texture-content
- **wasm**: cpp-on-the-web
<!-- end of guide list -->
