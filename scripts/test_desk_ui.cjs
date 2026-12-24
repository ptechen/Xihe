// End-to-end test for the same Rust service embedded in the macOS app.
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const { mkdtempSync, readFileSync, rmSync } = require("node:fs");
const { createServer } = require("node:http");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { chromium } = require("playwright");

async function endpoint(name, native = false) {
  const calls = [];
  const service = createServer(async (req, res) => {
    if (req.method === "GET" && req.url === "/v1/models") {
      if (native) {
        assert.equal(req.headers["x-api-key"], "test-credential");
        assert.equal(req.headers["anthropic-version"], "2023-06-01");
      }
      res.end(
        JSON.stringify({
          data: [{ id: name }, { id: name + "-long".repeat(20) }],
        }),
      );
      return;
    }
    let raw = "";
    for await (const chunk of req) raw += chunk;
    const body = JSON.parse(raw);
    calls.push({
      body,
      key: req.headers.authorization,
      apiKey: req.headers["x-api-key"],
      version: req.headers["anthropic-version"],
      path: req.url,
    });
    const answer = name + " 的回复 <script>window.injected=true</script>";
    const usage = { prompt_tokens: 7, completion_tokens: 3, total_tokens: 10 };
    if (native) {
      res.writeHead(200, { "content-type": "text/event-stream" });
      const send = (event) =>
        res.write(
          "event: " +
            event.type +
            "\r\ndata: " +
            JSON.stringify(event) +
            "\r\n\r\n",
        );
      send({
        type: "message_start",
        message: {
          type: "message",
          model: name,
          usage: {
            input_tokens: 2,
            cache_creation_input_tokens: 1,
            cache_read_input_tokens: 4,
            output_tokens: 1,
          },
        },
      });
      send({
        type: "content_block_start",
        index: 0,
        content_block: { type: "text", text: "" },
      });
      send({
        type: "content_block_delta",
        index: 0,
        delta: { type: "text_delta", text: answer },
      });
      setTimeout(() => {
        send({ type: "content_block_stop", index: 0 });
        send({
          type: "message_delta",
          delta: { stop_reason: "end_turn" },
          usage: { output_tokens: 3 },
        });
        send({ type: "message_stop" });
        res.end();
      }, 550);
      return;
    }
    if (body.stream) {
      res.writeHead(200, { "content-type": "text/event-stream" });
      res.write(
        "data: " +
          JSON.stringify({
            model: name,
            choices: [{ delta: { content: answer } }],
          }) +
          "\n\n",
      );
      if (body.messages.at(-1).content === "hold") return;
      setTimeout(
        () =>
          res.end(
            "data: " +
              JSON.stringify({
                choices: [{ delta: {}, finish_reason: "stop" }],
                usage,
              }) +
              "\n\ndata: [DONE]\n\n",
          ),
        650,
      );
    } else {
      setTimeout(
        () =>
          res.end(
            JSON.stringify({
              model: name,
              usage,
              choices: [
                {
                  message: { role: "assistant", content: answer },
                  finish_reason: "stop",
                },
              ],
            }),
          ),
        550,
      );
    }
  });
  service.listen(0, "127.0.0.1");
  await once(service, "listening");
  return {
    service,
    calls,
    base: "http://127.0.0.1:" + service.address().port + "/v1",
  };
}

async function run(native) {
  const work = mkdtempSync(join(tmpdir(), "xihe-ui-"));
  const left = await endpoint("alpha"),
    right = await endpoint("beta", native);
  const bin = spawn(
    process.env.XIHE_WORKBENCH || "target/debug/xihe-workbench",
    ["--db", join(work, "chats.sqlite")],
    { stdio: ["ignore", "pipe", "inherit"] },
  );
  const exit = once(bin, "exit");
  let browser;
  try {
    const url = await Promise.race([
      once(bin.stdout, "data").then(([line]) => line.toString().trim()),
      exit.then(() => {
        throw Error("service exited");
      }),
    ]);
    const address = new URL(url);
    assert.equal((await fetch(address.origin + "/api/state")).status, 401);
    assert.equal((await fetch(address.origin + "/tasks")).status, 404);
    browser = await chromium.launch({
      executablePath: process.env.XIHE_CHROME,
    });
    const p = await browser.newPage({ viewport: { width: 1330, height: 830 } });
    p.setDefaultTimeout(6000);
    const errors = [];
    p.on("pageerror", (e) => errors.push(e.message));
    const click = (selector) => p.locator(selector).click();
    const checkSelects = async (count) => {
      const fields = p.locator("dialog select:visible");
      assert.equal(await fields.count(), count);
      for (const field of await fields.all()) {
        const { height, arrow, padding } = await field.evaluate((select) => {
          const style = getComputedStyle(select);
          return {
            height: select.offsetHeight,
            arrow: style.backgroundImage,
            padding: parseFloat(style.paddingRight),
          };
        });
        assert.equal(height, 44);
        assert.notEqual(arrow, "none");
        assert(padding >= 32);
      }
      assert(
        await p
          .locator("dialog")
          .evaluate((el) => el.scrollWidth <= el.clientWidth),
      );
    };
    const dialogDone = () => p.waitForSelector("dialog", { state: "hidden" });
    const submit = async () => {
      await click("dialog [type=submit]");
      await dialogDone();
    };
    const send = async (text) => {
      await p.fill("#text", text);
      await click("#send");
    };
    await p.goto(url);
    await p.waitForSelector("#health.online");
    assert(!p.url().includes(address.hash));
    assert.equal(await p.locator("#rooms .room").count(), 0);
    await click("nav [data-do=snippets]");
    await click("dialog [data-do=editSnippet]");
    await p.setInputFiles("#import", {
      name: "starter.md",
      mimeType: "text/markdown",
      buffer: Buffer.from("Review my text"),
    });
    await p.waitForFunction(
      () =>
        document.querySelector("textarea[name=text]").value ===
        "Review my text",
    );
    await click("dialog [type=submit]");
    await p.waitForSelector("dialog [data-do=idea]");
    await p.keyboard.press("Escape");
    await p.fill("#text", "/sta");
    await p.press("#text", "Enter");
    assert.equal((await p.inputValue("#text")).trim(), "Review my text");
    await p.fill("#text", "");
    for (const provider of [left, right]) {
      await click("nav [data-do=models]");
      await click("dialog [data-do=addModel]");
      await checkSelects(1);
      if (native && provider === right) {
        await p.selectOption("#protocol", "anthropic");
        assert.equal(
          await p.inputValue("#base"),
          "https://api.anthropic.com/v1",
        );
        await p.check("input[name=cache]");
        await p.fill("#maxTokens", "512");
        await p.selectOption("#auth", "bearer");
        assert.equal(await p.textContent("#credentialLabel"), "Bearer 令牌");
        await p.selectOption("#auth", "key");
        if (process.env.XIHE_UI_PREVIEW)
          await p.screenshot({ path: "target/Xihe-Anthropic.png" });
      }
      await p.fill("#base", provider.base);
      if (native && provider === right)
        await p.fill("input[name=secret]", "test-credential");
      await click("[data-do=discover]");
      await p.waitForSelector("#detected");
      const [longName] = await p.selectOption("#detected", { index: 1 });
      assert.equal(await p.inputValue("#modelID"), longName);
      await checkSelects(native && provider === right ? 3 : 2);
      await p.selectOption("#detected", { index: 0 });
      if (provider === right) {
        await p.fill("input[name=secret]", "test-credential");
        if (!native) await p.uncheck("input[name=stream]");
      }
      await submit();
    }
    await click("nav [data-do=agents]");
    await click("dialog [data-do=addAgent]");
    await p.fill("dialog [name=name]", "评审员");
    await p.fill("dialog [name=prompt]", "检查不一致的结论。");
    await checkSelects(1);
    await p.selectOption("dialog select", { index: 1 });
    await submit();
    await p.waitForFunction(() =>
      document.querySelector("#current").textContent.includes("评审员"),
    );
    for (const anchor of ["#current", "#model"]) {
      await click(anchor);
      const trigger = await p.locator(anchor).boundingBox();
      const menu = await p.locator("#popover").boundingBox();
      assert(menu.width <= 354);
      assert(
        menu.y >= trigger.y + trigger.height ||
          menu.y + menu.height <= trigger.y,
      );
      const rows = await p
        .locator("#popover .choice")
        .evaluateAll((items) => items.map((item) => item.offsetTop));
      assert(rows.length >= 2);
      assert(rows.every((top, i) => i === 0 || top > rows[i - 1]));
      await p.keyboard.press("Escape");
    }
    await click("#multi");
    await p.locator("[name=member]").first().check();
    await submit();
    await click("#model");
    await checkSelects(2);
    await submit();
    await send("第一轮");
    await p.waitForFunction(
      () => document.querySelectorAll(".wait").length === 2,
    );
    await p.waitForFunction(
      () =>
        document.querySelectorAll(".answer").length === 2 &&
        !document.querySelector(".wait"),
    );
    assert.equal(await p.locator(".answer .error").count(), 0);
    assert(!(await p.evaluate(() => window.injected)));
    assert.equal(left.calls[0].body.model, "alpha");
    assert.equal(right.calls[0].body.model, "beta");
    assert.equal(left.calls[0].path, "/v1/chat/completions");
    if (native) {
      const call = right.calls[0];
      assert.equal(call.key, undefined);
      assert.equal(call.apiKey, "test-credential");
      assert.equal(call.version, "2023-06-01");
      assert.equal(call.path, "/v1/messages");
      assert.equal(call.body.system, "检查不一致的结论。");
      assert.equal(call.body.max_tokens, 512);
      assert.equal(call.body.cache_control.type, "ephemeral");
      assert.equal(call.body.messages[0].content[0].text, "第一轮");
      assert.equal(call.body.stream, true);
      assert.equal(call.body.stream_options, undefined);
      assert(
        (await p.locator(".answer").nth(1).innerText()).includes("10 tokens"),
      );
    } else {
      assert.equal(right.calls[0].key, "Bearer test-credential");
      assert.equal(
        right.calls[0].body.messages[0].content,
        "检查不一致的结论。",
      );
    }
    assert.equal(left.calls[0].key, undefined);
    await send("hold");
    await p.locator(".wait").first().waitFor();
    await p.waitForFunction(
      () =>
        document.querySelectorAll(".answer").length === 4 &&
        document.querySelectorAll(".wait").length === 1,
    );
    await click(".answer [data-do=stop]");
    await p.waitForFunction(() =>
      document.querySelector("#messages").textContent.includes("已停止"),
    );
    assert(!JSON.stringify(right.calls[1]).includes("alpha"));
    assert(!JSON.stringify(left.calls[1]).includes("beta"));
    await p.reload();
    await p.waitForSelector(".answer");
    assert.equal(await p.locator("#team button").count(), 2);
    await click("[data-do=panel]");
    const download = p.waitForEvent("download");
    await click("[data-do=export]");
    assert(
      readFileSync(await (await download).path(), "utf8").includes(
        "alpha 的回复",
      ),
    );
    await click("#details [data-do=panel]");
    await click(".room [data-do=roomMenu]");
    await click("[data-do=rename]");
    await p.fill("dialog [name=title]", "双模型对话");
    await submit();
    await click("nav [data-do=new]");
    await p.locator("#welcome").waitFor();
    await p.setViewportSize({ width: 390, height: 844 });
    await click("#theme");
    await click("#openRail");
    await click("nav [data-do=models]");
    await p
      .locator("dialog [data-do=editModel]")
      .filter({ hasText: "beta" })
      .click();
    assert(await p.isDisabled("#protocol"));
    await checkSelects(native ? 2 : 1);
    await p.keyboard.press("Escape");
    await dialogDone();
    await p.setInputFiles("#file", {
      name: "notes.txt",
      mimeType: "text/plain",
      buffer: Buffer.from("fixture"),
    });
    await p.waitForSelector("#attachment button");
    await send("读取资料");
    await p.waitForSelector(".answer");
    await p.waitForFunction(() => !document.querySelector(".wait"));
    assert(left.calls.at(-1).body.messages.at(-1).content.includes("fixture"));
    assert.equal(left.calls.at(-1).body.messages.length, 2);
    assert(
      await p.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    );
    await click("#openRail");
    await click("nav [data-do=search]");
    await p.fill("#query", "双模型");
    await click("#matches [data-do=room]");
    await p.waitForSelector(".multiple");
    assert(
      await p.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    );
    await click("#openRail");
    await click(".room.active [data-do=roomMenu]");
    await click("[data-do=deleteRoom]");
    await submit();
    await p.waitForFunction(
      () => document.querySelectorAll(".room").length === 1,
    );
    assert.deepEqual(errors, []);
    console.log(
      (native ? "PASS OpenAI + Anthropic, " : "PASS OpenAI, ") +
        "authenticated workspace, two endpoints, streams, cancellation, history, agent routing, mobile, export",
    );
  } finally {
    if (browser) await browser.close();
    bin.kill("SIGINT");
    await exit;
    for (const server of [left.service, right.service]) {
      server.closeAllConnections();
      server.close();
    }
    rmSync(work, { recursive: true, force: true });
  }
}
run(false)
  .then(() => run(true))
  .catch((err) => {
    console.error(err);
    process.exitCode = 1;
  });
