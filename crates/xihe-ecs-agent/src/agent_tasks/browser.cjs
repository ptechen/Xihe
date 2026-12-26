// Process invoked by the Rust host with one approved recipe. No page-supplied code runs in Node.
const { readFileSync } = require("node:fs");
const request = JSON.parse(readFileSync(0, "utf8"));
const { chromium } = require(request.module);

async function browse() {
  const root = new URL(request.url);
  const allowed = new Set([
    root.href,
    ...request.pages.map((p) => new URL(p, root).href),
  ]);
  const permitted = (url) => {
    const u = new URL(url, root);
    return (
      u.origin === root.origin &&
      !u.username &&
      !u.password &&
      allowed.has(u.href)
    );
  };
  const browser = await chromium.launch({
    executablePath: request.chrome,
    headless: true,
    chromiumSandbox: true,
    args: [
      "--disable-background-networking",
      "--disable-sync",
      "--use-mock-keychain",
    ],
  });
  try {
    const context = await browser.newContext({
      serviceWorkers: "block",
      acceptDownloads: false,
    });
    await context.routeWebSocket("**/*", (socket) => socket.close());
    await context.route("**/*", async (route) => {
      const req = route.request();
      if (req.method() !== "GET" || !permitted(req.url())) return route.abort();
      // Refuse redirects before Chromium can follow a redirected request.
      const res = await route.fetch({ maxRedirects: 0, timeout: 5000 });
      if (res.status() >= 300 && res.status() < 400) return route.abort();
      await route.fulfill({ response: res });
    });
    const page = await context.newPage();
    context.on("page", (p) => {
      if (p !== page) p.close().catch(() => {});
    });
    page.setDefaultTimeout(4000);
    const response = await page.goto(root.href, {
      waitUntil: "domcontentloaded",
    });
    if (!response || !response.ok()) throw Error("page failed");
    const results = [];
    let screenshot;
    for (const step of request.actions) {
      if (!permitted(page.url())) throw Error("outside authorized pages");
      const element = page.locator(step.selector);
      switch (step.op) {
        case "fill":
          await element.fill(request.value);
          break;
        case "click_if_visible":
          if (await element.isVisible()) await element.click();
          break;
        case "snapshot":
          results.push((await element.ariaSnapshot()).slice(0, 8192));
          break;
        case "screenshot": {
          const bounds = await element.boundingBox();
          if (!bounds || bounds.width > 2048 || bounds.height > 2048 || screenshot)
            throw Error("invalid screenshot area");
          const bytes = await element.screenshot({
            type: "jpeg", quality: 70, animations: "disabled",
            mask: [page.locator('input[type="password"]')],
          });
          if (bytes.length > 300000) throw Error("image too large");
          screenshot = {mimeType:"image/jpeg", data:bytes.toString("base64")};
          results.push("Screenshot");
          break;
        }
        case "click":
          await element.click();
          break;
        case "wait":
          await element.waitFor();
          break;
        case "follow": {
          const href = await element.getAttribute("href");
          if (!href) throw Error("expected a link");
          const url = new URL(href, page.url());
          if (!permitted(url)) throw Error("unauthorized link");
          const next = await page.goto(url.href, {
            waitUntil: "domcontentloaded",
          });
          if (!next || !next.ok()) throw Error("navigation failed");
          break;
        }
        case "read":
          results.push((await element.innerText()).slice(0, 8192));
          break;
        default:
          throw Error("unknown action");
      }
    }
    if (!permitted(page.url()) || !results.length)
      throw Error("missing result");
    process.stdout.write(JSON.stringify({ url: page.url(), results, screenshot }));
  } finally {
    await browser.close();
  }
}
browse().catch(() => {
  process.exitCode = 1;
});
