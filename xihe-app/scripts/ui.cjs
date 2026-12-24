// Browser-to-Rust end-to-end test. The test host owns a temporary directory.
const { chromium } = require("playwright");
const { spawn, execFileSync } = require("node:child_process");
const { createInterface } = require("node:readline");
const { createServer } = require("node:http");
const { once } = require("node:events");
const { resolve, extname } = require("node:path");
const fs = require("node:fs");
const assert = require("node:assert/strict");

async function run() {
  const binary =
    process.env.XIHE_HOST ||
    execFileSync(
      "cargo",
      [
        "test",
        "--locked",
        "-p",
        "xihe-app",
        "--lib",
        "--no-run",
        "--message-format=json",
      ],
      { encoding: "utf8", maxBuffer: 20_000_000 },
    )
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l))
      .find((a) => a.executable && a.profile.test).executable;
  const host = spawn(
    binary,
    ["tests::stdio", "--ignored", "--exact", "--nocapture"],
    { stdio: ["pipe", "pipe", "inherit"] },
  );
  const pending = [];
  createInterface({ input: host.stdout }).on("line", (line) => {
    if (!line.includes("XIHE ")) return;
    const result = JSON.parse(line.slice(line.indexOf("XIHE ") + 5));
    pending.shift()(result);
  });
  const root = resolve(process.env.XIHE_DIST || "dist");
  const server = createServer((req, res) => {
    const file = resolve(
      root,
      "." + (req.url === "/" ? "/index.html" : req.url),
    );
    if (!file.startsWith(root + "/") || !fs.existsSync(file)) {
      res.writeHead(404);
      res.end();
      return;
    }
    res.setHeader(
      "content-type",
      {
        ".html": "text/html",
        ".js": "text/javascript",
        ".css": "text/css",
        ".wasm": "application/wasm",
        ".svg": "image/svg+xml",
      }[extname(file)] || "application/octet-stream",
    );
    fs.createReadStream(file).pipe(res);
  });
  const requests = [];
  const demo = createServer(async (req, res) => {
    let raw = "";
    for await (const part of req) raw += part;
    const body = JSON.parse(raw);
    requests.push(body);
    const tool = body.tools?.find((t) => t.function.name === "world_clock");
    let message = { role: "assistant", content: "已完成" };
    if (body.messages[0].content.includes("Xihe 训练 Agent"))
      message.content = JSON.stringify([
        {op:"lora",target:"qv",rank:8}, {op:"probe"},
        {op:"fit",rate_ppm:1000}, {op:"evaluate"},
      ]);
    if (body.messages[0].content.includes("仅复盘下面的资料"))
      message.content = JSON.stringify({skill:{title:"验收清单",body:"检查版本并记录测试结果"}});
    if (body.messages[0].content.includes("根据协作者名称把任务分工"))
      message.content = JSON.stringify(["列出风险"]);
    const text = body.messages.at(-1).content;
    if (text.includes("审查上线风险") && text.includes("assignment"))
      message.content = "核对预发布环境的验收记录，并确认回滚方案已演练。";
    if (text.includes("协作材料"))
      message.content = "上线前先核查蓝色预发布环境的验收记录，再确认回滚演练结果。";
    if (tool && body.messages.at(-1).role !== "tool" && /现在几点|查询时间/.test(text))
      message = {
        role: "assistant",
        content: "",
        tool_calls: [
          {
            id: "clock",
            type: "function",
            function: { name: "world_clock", arguments: "{}" },
          },
        ],
      };
    if (body.messages.at(-1).role === "tool")
      message.content = "时钟返回 " + body.messages.at(-1).content;
    res.end(
      JSON.stringify({
        model: "demo",
        choices: [
          {
            message,
            index: 0,
            finish_reason: message.tool_calls ? "tool_calls" : "stop",
          },
        ],
      }),
    );
  });
  for (const s of [server, demo]) {
    s.listen(0, "127.0.0.1");
    await once(s, "listening");
  }
  let browser, p;
  try {
    browser = await chromium.launch({
      executablePath: process.env.XIHE_CHROME,
    });
    p = await browser.newPage({ viewport: { width: 1240, height: 824 } });
    p.setDefaultTimeout(6500);
    const errors = [];
    p.on("pageerror", (e) => {
      errors.push(e.message);
      console.log(e.message);
    });
    p.on("console", (m) => {
      if (m.type() === "error") console.log(m.text().slice(0, 220));
    });
    await p.exposeFunction(
      "rust",
      (request) =>
        new Promise((done) => {
          pending.push(done);
          host.stdin.write(JSON.stringify(request) + "\n");
        }),
    );
    await p.addInitScript(() => {
      window.__TAURI__ = {
        core: {
          invoke: async (cmd, { request, theme }) => {
            if (cmd === "plugin:app|set_app_theme") {
              window.appTheme = theme;
              return;
            }
            const response = await window.rust(request);
            if ("Err" in response) throw response.Err;
            return response.Ok;
          },
        },
      };
    });
    const click = (name) =>
      p.getByRole("button", { name, exact: true }).first().click();
    const shot = async (name) =>
      p.screenshot({ path: "target/" + name + ".png", animations: "disabled" });
    const dialog = () =>
      p.locator('[role="dialog"]').waitFor({ state: "hidden" });
    const checkArtwork = async (page, glyphs) => {
      assert.deepEqual(
        await p
          .locator(".managed .tile i")
          .evaluateAll((icons) => icons.map((icon) => icon.dataset.i)),
        glyphs,
      );
      for (const palette of ["ember", "silver"]) {
        const art = p.locator(".service-art img:visible");
        assert.equal(await art.count(), 1);
        assert.equal(
          await art.getAttribute("src"),
          "public/illustrations/" + page + "-" + palette + ".svg",
        );
        await art.evaluate((image) => image.decode());
        for (const width of [1600, 1240, 980, 740, 646, 645, 390]) {
          await p.setViewportSize({ width, height: 824 });
          await p.mouse.move(1, 1);
          const fits = await p.locator(".managed").evaluate((view) => {
            const bounds = (selector) =>
              view.querySelector(selector).getBoundingClientRect();
            const image = bounds(".service-art");
            const button = bounds(".manage .import");
            const subtitle = bounds(".manage p");
            const cards = bounds(".cards");
            const title = document.createRange();
            title.selectNodeContents(view.querySelector(".manage h2"));
            const heading = title.getBoundingClientRect();
            return (
              view.scrollWidth <= view.clientWidth &&
              image.width > 150 &&
              image.height > 100 &&
              heading.right <= image.left &&
              Math.abs(heading.left - button.left) < 1 &&
              Math.abs(subtitle.left - button.left) < 1 &&
              heading.bottom <= subtitle.top &&
              subtitle.bottom < button.top &&
              button.right <= image.left &&
              button.bottom < cards.top &&
              image.bottom <= cards.top
            );
          });
          assert(fits, page + " " + palette + " at " + width);
          if (width === 1240 || width === 390) {
            await shot(
              (palette === "silver" ? "silver-" : "") +
                page +
                (width === 390 ? "-compact" : ""),
            );
          }
        }
        await p.setViewportSize({ width: 1240, height: 824 });
        await click("切换配色");
      }
    };
    await p.goto("http://127.0.0.1:" + server.address().port);
    await p.getByText("羲和助手", { exact: true }).first().waitFor();
    await p.locator("xihe-orbit[rendered]").waitFor();
    await shot("home");
    assert.equal(await p.evaluate(() => window.appTheme), "dark");
    await click("切换配色");
    await p.waitForFunction(() => window.appTheme === "light");
    await p.reload();
    await p.locator("html.paper xihe-orbit[rendered]").waitFor();
    await p.getByText("羲和助手", { exact: true }).first().waitFor();
    await shot("silver");
    await click("收起侧栏");
    assert(!(await p.locator("aside").isVisible()));
    await click("打开导航");
    await click("头脑风暴");
    assert.match(await p.getByLabel("消息").inputValue(), /创意/);
    await click("新对话");
    await p.keyboard.press("Meta+k");
    await p.locator("#market-search:focus").waitFor();
    await p.locator(".item").first().waitFor();
    await p.getByLabel("搜索扩展").blur();
    await shot("silver-market");
    // Deterministic remote pages, including an overlapping item and a transient error.
    const iconRoute = "https://clawhub.ai/api/v1/skill-icons/*";
    await p.route(iconRoute, route => route.fulfill({
      headers: { "access-control-allow-origin": "*" },
      contentType: "image/png",
      body: route.request().url().endsWith("a".repeat(64))
        ? fs.readFileSync("src-tauri/icons/32x32.png") : Buffer.from("bad data"),
    }));
    await p.evaluate(() => {
      const core = window.__TAURI__.core;
      window.realInvoke = core.invoke;
      window.marketRequests = [];
      core.invoke = async (cmd, args) => {
        const req = args.request;
        if (req?.op !== "search") return window.realInvoke(cmd, args);
        const key = (req.plugin ? "plugin" : "skill") + (req.cursor ?? "first");
        window.marketRequests.push(key);
        if (key === "skillsecond" && window.marketRequests.length === 2)
          throw "临时网络错误";
        if (req.plugin && window.failNextPlugin) {
          window.failNextPlugin = false;
          throw "插件暂不可用";
        }
        const prefix = req.plugin ? "plugin-" : "skill-";
        const items = Array.from({ length: 24 }, (_, i) => {
          const name = prefix + (i + (req.cursor ? 23 : 0));
          const icon = !req.cursor && i < 2 ? "/api/v1/skill-icons/" + (i ? "b" : "a").repeat(64)
            : i === 2 ? "emoji:☔" : i === 3 ? "lucide:Globe" : null;
          return { name, source: name, plugin: req.plugin, icon };
        });
        return { items, next_cursor: req.cursor ? null : "second", limited: false };
      };
    });
    const bottom = () => p.locator("#market").evaluate((el) => el.scrollTop = el.scrollHeight);
    const top = () => p.locator("#market").evaluate((el) => el.scrollTop = 0);
    const calls = () => p.evaluate(() => window.marketRequests);
    await click("技能");
    await click("浏览 ClawHub");
    await p.getByText("skill-23", { exact: true }).waitFor();
    await p.locator(".item").nth(0).locator(".tile.original img").waitFor();
    await p.locator(".item").nth(2).getByText("☔").waitFor();
    await p.locator(".item").nth(3).locator('[data-i="lucide"] svg').waitFor();
    await bottom();
    await click("重试");
    await p.getByText("skill-46", { exact: true }).waitFor();
    assert.equal(await p.locator(".item").count(), 47);
    await top();
    await click("插件");
    await p.getByText("plugin-23", { exact: true }).waitFor();
    await p.locator(".item").nth(0).locator(".tile.original img").waitFor();
    await p.locator(".item").nth(1).locator(".tile img").waitFor({ state: "detached" });
    assert(await p.locator(".item").nth(1).locator(".tile i").isVisible());
    await bottom();
    await p.getByText("plugin-46", { exact: true }).waitFor();
    await top();
    await click("技能");
    await bottom();
    await p.getByText("skill-46", { exact: true }).waitFor();
    await bottom();
    await p.getByText("已显示全部结果").waitFor();
    assert.deepEqual(await calls(), [
      "skillfirst", "skillsecond", "skillsecond", "pluginfirst", "pluginsecond",
    ]);
    await top();
    await p.getByLabel("搜索扩展").fill("local-query-only");
    await p.getByText("本机暂无匹配结果，按回车搜索 ClawHub。").waitFor();
    assert.equal((await calls()).length, 5);
    await click("全部");
    await p.evaluate(() => { window.failNextPlugin = true; });
    await click("浏览 ClawHub");
    await p.getByText("skill-23", { exact: true }).waitFor();
    await click("重试");
    await p.getByText("ClawHub · 已加载 48 项").waitFor();
    assert.deepEqual((await calls()).slice(5).sort(), ["pluginfirst", "pluginfirst", "skillfirst"]);
    await bottom();
    await p.getByText("plugin-23", { exact: true }).waitFor();
    await bottom();
    await p.getByText("ClawHub · 已加载 94 项").waitFor();
    assert.deepEqual((await calls()).slice(8).sort(), ["pluginsecond", "skillsecond"]);
    await top();
    await p.evaluate(() => { window.__TAURI__.core.invoke = window.realInvoke; });
    await p.unroute(iconRoute);
    await click("插件");
    await p.getByLabel("搜索扩展").fill("世界时钟");
    assert.equal(await p.locator(".item").count(), 1);
    await click("推荐排序");
    await click("按名称");
    await click("全部");
    await click("切换配色");
    await click("对话");
    await click("扩展市场");
    await p.locator(".item").first().waitFor();
    await shot("market");
    for (const name of ["方案评审", "世界时钟"]) {
      await p
        .locator(".item")
        .filter({ hasText: name })
        .first()
        .getByText("安装", { exact: true })
        .click();
      await click("信任并安装");
      await dialog();
    }
    await p.locator(".tabs button").filter({ hasText: "已安装" }).click();
    await click("启用");
    await p.getByText("停用", { exact: true }).first().waitFor();
    await click("启用");
    await click("信任并启用");
    await dialog();
    await p.waitForFunction(
      () => document.querySelectorAll(".enabled").length === 2,
    );
    await click("模型服务");
    await click("添加模型");
    await p.locator("form select").selectOption("anthropic");
    await shot("model");
    assert.equal(
      await p
        .locator("form select")
        .first()
        .evaluate((s) => s.offsetHeight),
      44,
    );
    await p.locator("form select").first().selectOption("gateway");
    assert.equal(
      await p.getByLabel("服务地址").inputValue(),
      "http://127.0.0.1:18789/v1",
    );
    assert.equal(await p.getByLabel("模型 ID").inputValue(), "openclaw:main");
    await p.locator("form select").first().selectOption("openai");
    await p
      .getByLabel("服务地址")
      .fill("http://127.0.0.1:" + demo.address().port + "/v1");
    await p.getByLabel("模型 ID").fill("demo");
    await click("保存模型");
    await dialog();
    await click("添加模型");
    await p.locator("form select").selectOption("anthropic");
    await p.getByLabel("模型 ID").fill("second-model");
    await click("保存模型");
    await dialog();
    await click("添加模型");
    await p.locator("form select").selectOption("gateway");
    await click("保存模型");
    await dialog();
    await click("添加模型");
    await p.getByLabel("服务地址").fill("https://models.example.com/v1");
    await p.getByLabel("模型 ID").fill("remote");
    await click("保存模型");
    await dialog();
    await checkArtwork("models", ["layers", "skill", "pack", "cloud"]);
    const fixture = process.env.XIHE_EVOLUTION_FIXTURES;
    const evolve = p.getByRole("button", { name: "本地模型进化" });
    assert.equal(await evolve.count(), 1);
    assert.equal(await evolve.innerText(), "模型进化 · 已关闭");
    await evolve.click();
    const directory = p.getByLabel("当前模型权重目录");
    await directory.waitFor();
    assert.equal(await p.getByLabel("教师模型目录").count(), 0);
    assert.equal(await p.getByLabel("学生模型目录").count(), 0);
    await shot("evolution-off");
    if (fixture) {
      assert.doesNotMatch(await p.locator(".modal").innerText(), /教师|学生|蒸馏/);
      await directory.fill(resolve(fixture, "demo"));
      await click("开启模型进化");
      await p.getByText("训练总数", { exact: true }).waitFor({ timeout: 30000 });
      assert(await p.getByRole("button", { name: "开始训练" }).isDisabled());
    }
    await click("关闭");
    await click("智能体");
    for (const [name, prompt] of [
      ["代码助手", "分析代码实现，检查边界条件，给出修改建议。"],
      ["分析师", "对比多个来源，归纳结论并标注证据。"],
      ["写作助手", "整理文章结构，润色文字并统一表达风格。"],
    ]) {
      await click("新建智能体");
      await p.getByLabel("名称").fill(name);
      await p.getByLabel("角色指令").fill(prompt);
      await click("保存智能体");
      await dialog();
    }
    await checkArtwork("agents", ["bot", "code", "trend", "pen"]);
    await click("对话");
    await p.locator(".route").click();
    await p
      .locator(".popover")
      .getByText("second-model", { exact: true })
      .click();
    await p.locator(".route").filter({ hasText: "second-model" }).waitFor();
    await click("当前智能体");
    await shot("agent-menu");
    await p.locator(".agentsMenu").getByText("分析师", { exact: true }).click();
    assert.equal(await p.locator(".route").innerText(), "demo");
    await click("技能");
    await p.getByText("当前智能体还没有启用技能").waitFor();
    await p.keyboard.press("Escape");
    await click("当前智能体");
    await p
      .locator(".agentsMenu")
      .getByText("羲和助手", { exact: true })
      .click();
    assert.equal(await p.locator(".route").innerText(), "second-model");
    await p.locator(".route").click();
    await shot("model-menu");
    await p.locator(".popover").getByText("demo", { exact: true }).click();
    await p.locator(".route").filter({ hasText: "demo" }).waitFor();
    await p.getByLabel("消息").fill("/");
    await click("/review");
    assert.equal(await p.getByLabel("消息").inputValue(), "/review ");
    await p.locator("textarea").fill("现在几点？");
    await click("发送");
    await p.locator(".answer").filter({ hasText: "时钟返回" }).waitFor();
    assert((await p.locator(".answer").last().innerText()).includes("年"));
    await shot("chat");
    const askClock = async (n) => {
      await click("新对话");
      await p.getByLabel("消息").fill("查询时间 " + n);
      await click("发送");
      await p.locator(".feedback").waitFor();
      assert.equal(requests.at(-2).messages.length, 2);
      assert.doesNotMatch(requests.at(-1).messages[0].content, /verified tool sequence/);
      return requests.at(-2).messages[0].content;
    };
    const helpful = async () => {
      await click("有帮助");
      await p.getByText("已反馈 · 有帮助", { exact: true }).waitFor();
    };
    await helpful();
    if (fixture) {
      await click("加入训练集");
      await click("授权加入训练集");
      await p.getByText("已加入训练集", { exact: true }).waitFor();
      await click("模型服务");
      await evolve.click();
      await p.getByRole("button", { name:"导入样本" }).waitFor();
      assert.equal(await p.locator(".learn-counts dd").first().innerText(), "1");
      await click("导入样本");
      await p.locator(".modal textarea").fill(fs.readFileSync(resolve(fixture,"approved.jsonl"),"utf8"));
      await p.locator(".modal input[type=checkbox]").check();
      await click("确认导入");
      await click("开始训练");
      assert(await p.getByLabel("由本机训练 Agent 生成训练指令").isChecked());
      await click("确认训练");
      await p.getByText(/灰度试用 · 5%/).waitFor({timeout:30000});
      await p.getByText(/Agent · QV · 秩 8/).waitFor();
      await shot("evolution-canary");
      await p.setViewportSize({width:390,height:520});
      assert(await p.locator(".modal").evaluate(el=>el.scrollWidth<=el.clientWidth));
      await p.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
      assert.equal(await p.locator(".overlay").count(),1);
      await shot("evolution-compact");
      await click("回滚模型");
      await click("确认回滚");
      await p.getByText("已回退到原服务").waitFor();
      await click("关闭进化");
      await click("确认关闭");
      await click("清除进化数据");
      await click("确认清除");
      await directory.waitFor();
      assert.equal(await directory.inputValue(), "");
      assert.equal(await p.getByLabel("教师模型目录").count(), 0);
      await click("关闭");
      await p.setViewportSize({width:1240,height:824});
      await click("对话");
    } else {
      assert.equal(await p.getByText("加入训练集").count(), 0);
    }
    await askClock(2);
    await helpful();
    await click("学习记录");
    await p.getByText("待验证", { exact: true }).waitFor();
    await click("关闭");
    assert.doesNotMatch(await askClock(3), /verified tool sequence/);
    await helpful();
    assert.match(await askClock(4), /verified tool sequence, if relevant: world_clock/);
    await click("纠正与偏好");
    await click("简洁回答");
    await dialog();
    assert.match(await askClock(5), /Keep the answer concise/);
    await click("没帮助");
    await p.getByText("已反馈 · 没帮助").waitFor();
    assert.match(await askClock(6), /Verify the result/);
    await click("学习记录");
    await p.getByRole("button", { name: "回滚流程" }).waitFor();
    await shot("learning");
    await p.setViewportSize({ width: 390, height: 520 });
    assert(await p.locator(".modal").evaluate((el) => el.scrollWidth <= el.clientWidth));
    await shot("learning-compact");
    await click("回滚流程");
    await click("确认回滚");
    await p.getByText("已回滚", { exact: true }).waitFor();
    await click("暂停学习");
    await p.getByRole("button", { name: "恢复学习" }).waitFor();
    await click("关闭");
    assert.equal(await p.locator(".feedback").count(), 0);
    await p.setViewportSize({ width: 1240, height: 824 });
    await click("智能体");
    await click("学习已暂停");
    await click("恢复学习");
    await p.getByRole("button", { name: "暂停学习" }).waitFor();
    await click("清除学习记录");
    await click("确认清除");
    await p.getByText(/还没有学习记录/).waitFor();
    await click("关闭");
    await click("对话");
    assert.doesNotMatch(await askClock(7), /Optional guidance/);
    await click("搜索会话");
    await p.getByLabel("搜索会话").fill("没有这条历史");
    await p.getByText("未找到会话").waitFor();
    await p.getByLabel("搜索会话").fill("几点");
    await p.getByText("现在几点？", { exact: true }).first().waitFor();
    await p.keyboard.press("Escape");
    await click("新对话");
    await p.locator("xihe-orbit[rendered]").waitFor();
    await shot("configured");
    await p.setViewportSize({ width: 390, height: 520 });
    await shot("compact");
    await click("技能");
    await p.locator(".popover").waitFor();
    await p.keyboard.press("Escape");
    assert(
      await p
        .locator(".chat")
        .evaluate((el) => el.scrollWidth <= el.clientWidth),
    );
    await p.setViewportSize({ width: 390, height: 800 });
    await click("打开导航");
    await click("扩展市场");
    await p.locator(".item").first().waitFor();
    await shot("narrow");
    assert(
      await p
        .locator(".scroll")
        .evaluate((el) => el.scrollWidth <= el.clientWidth),
    );
    await p.locator(".tabs button").filter({ hasText: "已安装" }).click();
    await click("卸载");
    await click("确认移除");
    await dialog();
    assert.equal(await p.locator(".item").count(), 1);
    await p.setViewportSize({width:1240,height:824});
    await click("工作中心");
    await click("新记忆");
    await p.getByLabel("记忆标题").fill("发布环境");
    await p.getByLabel("记忆内容").fill("预发布环境使用蓝色标记，验证完成再切换到线上。");
    await p.getByLabel("优先引用这条记忆").check();
    await click("保存并启用");
    await dialog();
    await click("新技能");
    await p.getByLabel("技能名").fill("交付检查");
    await p.getByLabel("适用场景与步骤").fill("先核对版本和变更范围，然后列出验收证据与回滚方式。");
    await click("保存并启用");
    await dialog();
    await p.getByText("/交付检查",{exact:true}).waitFor();
    await shot("work-center");
    await click("开启复盘");
    await p.getByRole("button",{name:"关闭复盘"}).waitFor();
    await click("新对话");
    await p.getByLabel("消息").fill("/");
    await click("/交付检查");
    await click("发送");
    await p.getByText(/参考了 交付检查 · 发布环境/).waitFor();
    await helpful();
    await click("审核草稿");
    await p.getByText("/验收清单",{exact:true}).waitFor();
    await click("确认采用");
    await p.getByText("待审核",{exact:true}).waitFor({state:"hidden"});
    await click("关闭复盘");
    await p.getByRole("button",{name:"开启复盘"}).waitFor();
    await click("配置检索");
    await p.getByLabel("检索同一智能体和模型的其他会话").check();
    await click("保存检索设置");
    await dialog();
    await p.getByText(/关键词与字符匹配，检索历史问答/).waitFor();
    await click("对照评测");
    await p.locator(".modal textarea").fill(JSON.stringify({question:"回复已完成",answer:"已完成"}));
    await click("开始对照评测");
    await p.getByText(/基础 1.1.*学习后 1.1/).waitFor();
    await click("关闭");
    await click("任务看板");
    await click("开启后台");
    await p.getByRole("button",{name:"关闭后台"}).waitFor();
    await click("关闭后台");
    await p.getByRole("button",{name:"开启后台"}).waitFor();
    await click("新建作业");
    await p.getByLabel("交付要求").fill("整理交接记录");
    await p.getByLabel("资料副本（可选）").fill("发布计划已确定");
    if (process.env.XIHE_TEST_WORKER) {
      await click("提交作业");
      await dialog();
      await p.getByRole("button",{name:"通过验收"}).waitFor({timeout:12000});
      await shot("studio-board");
      await click("通过验收");
      await p.locator(".board-row small").filter({hasText:"已验收"}).waitFor();
    } else {
      await click("关闭");
    }
    await click("任务与协作");
    await click("新建任务");
    await p.getByLabel("任务内容").fill("汇总今日交付");
    await p.getByLabel("定时执行").check();
    await click("保存计划");
    await dialog();
    await p.getByText("汇总今日交付").waitFor();
    await click("暂停计划");
    await p.getByRole("button",{name:"恢复计划"}).waitFor();
    await p.getByText("单次 · 已暂停").waitFor();
    await shot("work-tasks");
    await click("删除计划");
    await click("确认删除");
    await dialog();
    await click("新建任务");
    await p.getByLabel("任务内容").fill("审查上线风险");
    await p.getByLabel("分析师 · demo").check();
    await click("立即执行");
    await dialog();
    await p.getByText("分析师 · 查看协作意见").waitFor();
    await p.locator("details.consult summary").click();
    await p.getByText("列出风险",{exact:true}).waitFor();
    await p.locator(".feedback").waitFor();
    await p.locator(".answer").filter({hasText:"再确认回滚演练结果"}).waitFor();
    await shot("work-team");
    await click("工作中心");
    await click("工具连接");
    await click("配置工具");
    await p.getByLabel("允许桌面操作").check();
    await click("保存工具权限");
    await dialog();
    await p.getByText("已授权打开指定应用与新建草稿").waitFor();
    await click("消息渠道");
    await click("连接渠道");
    await p.locator(".modal select").selectOption("weixin");
    await p.getByLabel("iLink 机器人令牌").waitFor();
    await p.locator(".modal select").selectOption("feishu_app");
    await p.getByLabel("飞书会话与发送者",{exact:false}).waitFor();
    await p.locator(".modal select").selectOption("feishu");
    await p.getByLabel("机器人 Webhook 地址").waitFor();
    await click("关闭");
    await p.setViewportSize({width:390,height:520});
    await click("记忆与技能");
    assert(await p.locator(".center").evaluate(el=>el.scrollWidth<=el.clientWidth));
    await shot("work-compact");
    await p.setViewportSize({width:1240,height:824});
    await click("模型服务");
    await click("添加模型");
    await p.getByLabel("模型 ID").fill("glimmer_1_5");
    await click("保存模型");
    await dialog();
    await p.locator(".item.card").filter({hasText:"glimmer_1_5"}).getByRole("button",{name:"本地模型进化"}).click();
    await p.locator(".evo-hint, .evolution small").filter({hasText:/BF16|缓存的模型目录/}).first().waitFor();
    assert.doesNotMatch(await p.locator(".modal").innerText(), /教师|学生|蒸馏/);
    if (await p.locator(".evo-hint").count()) {
      assert(await p.getByRole("button",{name:"开启模型进化"}).isDisabled());
      await shot("evolution-glimmer");
      await p.setViewportSize({width:390,height:520});
      await p.locator("summary").click();
      assert(await p.locator(".modal").evaluate(el=>el.scrollWidth<=el.clientWidth));
    }
    assert.deepEqual(errors, []);
    console.log(
      "PASS Xihe learning, feedback, validation, rollback, pause, clear, themes, shortcuts, agent/model switching, skill menu, search, marketplace, plugin invocation, mobile layout, uninstall, memory, reviewed drafts, collaboration, scheduling, desktop permissions and channel configuration",
    );
  } catch (e) {
    if (p) {
      await p.screenshot({ path: "target/failed.png" });
      console.log((await p.locator("body").innerText()).slice(0, 410));
    }
    throw e;
  } finally {
    if (browser) await browser.close();
    server.close();
    demo.close();
    host.stdin.end();
    host.kill();
  }
}
run().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
