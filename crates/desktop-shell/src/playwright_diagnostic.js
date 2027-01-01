async (page) => {
  // Sent to the official Playwright server's run-code tool. Only `input` varies;
  // it is inserted as JSON, so nothing the model writes becomes code. The result
  // has the keys `details_from_value` (web_diagnostics.rs) reads.
  const input = __DAMAIAN_INPUT__;
  const capture = input.capture || {};
  const started = Date.now();
  // The MCP call itself is given 60 s. Ending before that keeps what was found.
  const left = (most) => Math.max(1, Math.min(most, 45000 - (Date.now() - started)));
  const short = (text, most) => {
    const value = String(text);
    return value.length > most ? `${value.slice(0, most)}…` : value;
  };
  const report = {
    url: input.url,
    page_errors: [],
    console: [],
    failed_requests: [],
    results: [],
    artifact_metadata: [],
  };
  const add = (list, item) => {
    if (list.length < 50) list.push(item);
  };
  const reason = (error) => short(String((error && error.message) || error).split("\n")[0], 500);
  // The server abandons a script when a dialog opens, so the page gets the answer
  // of Cancel without one. A warning says so where that can change what happens.
  await page.addInitScript(() => {
    window.alert = (text) => console.info(`alert: ${text}`);
    window.confirm = (text) => {
      console.warn(`confirm was answered with Cancel: ${text}`);
      return false;
    };
    window.prompt = (text) => {
      console.warn(`prompt was answered with Cancel: ${text}`);
      return null;
    };
  });
  page.on("pageerror", (error) => add(report.page_errors, short(error, 1000)));
  page.on("console", (message) => {
    const at = message.location() || {};
    // Chrome asks for this icon by itself, so a missing one is no fault of the page.
    if (/^Failed to load resource/.test(message.text()) && /\/favicon\.ico$/.test(at.url)) return;
    add(report.console, {
      type: message.type(),
      text: short(message.text(), 1000),
      location: { url: at.url, lineNumber: at.lineNumber, columnNumber: at.columnNumber },
    });
  });
  // An error answer the page never reads is also reported as an aborted request.
  const answered = new Set();
  page.on("response", (response) => {
    if (response.status() < 400) return;
    const request = response.request();
    answered.add(request);
    add(report.failed_requests, {
      url: response.url(),
      method: request.method(),
      resource_type: request.resourceType(),
      status: response.status(),
      status_text: response.statusText(),
    });
  });
  page.on("requestfailed", (request) => {
    if (answered.has(request)) return;
    add(report.failed_requests, {
      url: request.url(),
      method: request.method(),
      resource_type: request.resourceType(),
      failure: (request.failure() || {}).errorText,
    });
  });
  const open = async (url) => {
    const response = await page.goto(url, { waitUntil: "load", timeout: left(20000) });
    if (response) report.status = response.status();
  };
  const screenshot = async () => {
    if (!input.screenshots) return;
    const path = `${input.screenshots}/page-${report.artifact_metadata.length + 1}.png`;
    await page.screenshot({ path, scale: "css", timeout: left(10000) });
    const size = page.viewportSize() || {};
    report.artifact_metadata.push({
      kind: "screenshot",
      path,
      mime_type: "image/png",
      width: size.width,
      height: size.height,
    });
  };
  const need = (action, ...names) => {
    for (const name of names) {
      if (typeof action[name] === "string" && action[name] !== "") return action[name];
    }
    throw new Error(`\`${action.action}\` needs \`${names.join("` or `")}\``);
  };
  const perform = async (action) => {
    const timeout = left(5000);
    const at = () => page.locator(need(action, "selector")).first();
    switch (action.action) {
      case "goto": {
        const target = new URL(need(action, "url", "value"), page.url());
        // The approval named one origin, so a step may not leave it.
        if (target.origin !== new URL(input.url).origin) {
          throw new Error(`\`goto\` may only open pages of ${new URL(input.url).origin}`);
        }
        return open(target.href);
      }
      case "fill":
        return at().fill(String(action.value ?? action.text ?? ""), { timeout });
      case "click":
        return at().click({ timeout });
      case "press":
        return action.selector
          ? at().press(need(action, "key", "value"), { timeout })
          : page.keyboard.press(need(action, "key", "value"));
      case "select":
        return at().selectOption(need(action, "value", "text"), { timeout });
      case "submit":
        return at().evaluate(
          (element) => (element.form || element.closest("form") || element).requestSubmit(),
          undefined,
          { timeout },
        );
      case "wait":
        return page.waitForTimeout(left(Math.min(Number(action.ms) || 500, 10000)));
      case "wait_for_selector":
      case "expect_selector":
        return at().waitFor({ state: "visible", timeout });
      case "expect_text": {
        const text = need(action, "text", "value");
        const scope = action.selector ? page.locator(action.selector) : page.locator("body");
        return scope.filter({ hasText: text }).first().waitFor({ state: "visible", timeout });
      }
      case "screenshot":
        return screenshot();
      default:
        throw new Error("unknown action");
    }
  };

  if (input.viewport) await page.setViewportSize(input.viewport);
  try {
    await open(input.url);
  } catch (error) {
    report.error = true;
    report.message = reason(error);
    return report;
  }
  await page.waitForTimeout(left(Math.min(Number(input.wait_ms ?? 500), 10000)));
  const actions = input.actions || [];
  for (const [index, action] of actions.entries()) {
    const result = { step: index + 1, action: action.action, success: true };
    try {
      // The start page is open already; loading it twice would double its errors.
      const again = index === 0 && action.action === "goto";
      const url = again ? action.url || action.value || input.url : "";
      if (!again || new URL(url, input.url).href !== new URL(input.url).href) await perform(action);
    } catch (error) {
      result.success = false;
      result.error = reason(error);
    }
    report.results.push(result);
    // Later steps build on this one, so their failures would say nothing new.
    if (!result.success) break;
  }
  if (actions.length) await page.waitForTimeout(left(500));
  report.final_url = page.url();
  try {
    report.title = await page.title();
    if (capture.dom !== false) {
      report.dom_summary = await page.evaluate(() => {
        const clean = (text) => (text || "").replace(/\s+/g, " ").trim();
        const all = (selector) => [...document.querySelectorAll(selector)];
        const shown = (element) => element.getClientRects().length > 0;
        return {
          forms: document.forms.length,
          buttons: all("button, [role=button], input[type=submit], input[type=button]")
            .filter(shown)
            .map((button) =>
              clean(button.innerText || button.value || button.getAttribute("aria-label")).slice(0, 80),
            )
            .filter(Boolean)
            .slice(0, 30),
          status_text: clean(
            all("[role=status], [role=alert], [aria-live]")
              .filter(shown)
              .map((element) => element.innerText)
              .join(" "),
          ).slice(0, 500),
          visible_text_excerpt: clean(document.body && document.body.innerText).slice(0, 2000),
        };
      });
    }
    if (capture.screenshot !== false) await screenshot();
  } catch (error) {
    // What was collected before is still worth reading.
    add(report.console, { type: "warning", text: `Page summary incomplete: ${reason(error)}` });
  }
  if (capture.console === false) report.console = [];
  if (capture.network === false) report.failed_requests = [];
  return report;
}
