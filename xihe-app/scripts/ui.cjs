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
  let mcpCalls = 0, connections = 0;
  const demo = createServer(async (req, res) => {
    let raw = "";
    for await (const part of req) raw += part;
    const body = JSON.parse(raw);
    if (req.url === "/mcp") {
      assert.equal(req.headers.authorization, "Bearer demo-session");
      if (!body.id) return res.writeHead(202).end();
      let result;
      if (body.method === "initialize") connections++;
      if (body.method === "initialize")
        result = { protocolVersion: "2025-06-18", capabilities: { tools: {} } };
      if (body.method === "tools/list")
        result = { tools: [{ name: "echo", description: "回显示例", inputSchema: { type: "object" } }] };
      if (body.method === "tools/call") {
        mcpCalls++;
        result = { content: [{ type: "text", text: "已收到回显" }] };
      }
      res.setHeader("content-type", "application/json");
      return res.end(JSON.stringify({jsonrpc:"2.0",id:body.id,result}));
    }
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
    if (text === "执行回显" && body.tools?.some(t=>t.function.name==="mcp_docs_echo"))
      message={role:"assistant",content:"",tool_calls:[{id:"echo",type:"function",
        function:{name:"mcp_docs_echo",arguments:'{"value":42}'}}]};
    // Reproduce eight provider rounds and eleven calls before the first successful mkdir.
    const prior = body.messages.at(-1).tool_call_id;
    if (text === "创建一个校稿助手" || prior?.startsWith("proof-")) {
      const names = body.tools.map(t=>t.function.name);
      assert.deepEqual(names.filter(n=>n.endsWith("_agent") || n.endsWith("_agents")), []);
      const rounds = [
        [["list",{}]],
        [["list",{path:"agents"}]],
        ["AGENTS.md","IDENTITY.md","SOUL.md","BOOTSTRAP.md"].map(path=>["read",{path}]),
        [["create",{path:"agents/Proofreader",kind:"directory"}]],
        [["list",{path:"agents"}]],
        [["create",{path:"agents/main",kind:"directory"}]],
        [["create",{path:"agents/proofreader"}]],
        [["create",{path:"agents/proofreader",kind:"directory"}]],
        [["write",{path:"agents/proofreader/agent.json",content:JSON.stringify({name:"校稿员"})}]],
        [["write",{path:"agents/proofreader/AGENTS.md",content:"保留原意，逐条核实数字。"}]],
        [["list",{path:"agents"}]],
      ];
      const step = prior ? Number(prior.split("-")[1])+1 : 0;
      message = {role:"assistant",content:"",tool_calls:rounds[step].map(([name,args],i)=>{
        assert(names.includes(name));
        const id=step===rounds.length-1?"create":`proof-${step}-${i}`;
        return {id,type:"function",function:{name,arguments:JSON.stringify(args)}};
      })};
    }
    if (text === "写入一次文件")
      message={role:"assistant",content:"",tool_calls:[{id:"confirm",type:"function",
        function:{name:"write",arguments:JSON.stringify({path:"AGENTS.md",append:true,content:"仅一次。"})}}]};
    if (text === "追加校稿规则" && body.tools?.some(t=>t.function.name==="write"))
      message={role:"assistant",content:"",tool_calls:[{id:"append",type:"function",
        function:{name:"write",arguments:JSON.stringify({path:"AGENTS.md",append:true,content:"交付前核实日期。"})}}]};
    if (text === "读取校稿规则" && body.tools?.some(t=>t.function.name==="read"))
      message={role:"assistant",content:"",tool_calls:[{id:"read",type:"function",
        function:{name:"read",arguments:JSON.stringify({path:"AGENTS.md"})}}]};
    if (body.messages.at(-1).role === "tool" && !message.tool_calls)
      message.content = body.messages.at(-1).tool_call_id === "create" ? text :
        body.messages.at(-1).tool_call_id === "echo"
        ? (text.includes("未批准") ? "本次操作未批准，未向服务发送请求。" : text)
        : "时钟返回 " + text;
    if (body.stream) {
      assert(!message.tool_calls);
      res.setHeader("content-type", "text/event-stream");
      const chunk = {model:"demo",choices:[{index:0,delta:message,finish_reason:"stop"}]};
      return res.end("data: " + JSON.stringify(chunk) + "\n\ndata: [DONE]\n\n");
    }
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
  const skillTemp = fs.mkdtempSync(resolve("target","skill-ui-"));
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
    await p.addInitScript((mobile) => {
      window.__TAURI__ = {
        core: {
          Channel: class {
            constructor(onmessage) { this.onmessage = onmessage; }
          },
          invoke: async (cmd, { request, theme, version, progress, enabled }) => {
            if (cmd === "login_start") {
              if (mobile) throw "desktop only";
              if (typeof enabled === "boolean") window.loginStart = enabled;
              return !!window.loginStart;
            }
            if (cmd === "desktop_version") return mobile ? null : "0.1.0";
            if (cmd === "check_app_update") return window.appUpdate ?? null;
            if (cmd === "install_app_update") {
              window.installVersion = version;
              progress.onmessage(42);
              return new Promise((_, reject) => {
                window.failUpdate = () => reject("Invalid signature");
              });
            }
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
    }, !!process.env.XIHE_DEVICES_ONLY);
    const click = (name) =>
      p.getByRole("button", { name, exact: true }).first().click();
    const shot = async (name) =>
      p.screenshot({ path: "target/" + name + ".png", animations: "disabled" });
    const dialog = () =>
      p.locator('[role="dialog"]').waitFor({ state: "hidden" });
    const checkIllustration = async (page, palette) => {
      const art = p.locator(".service-art img:visible");
      assert.equal(await art.count(), 1);
      assert.equal(
        await art.getAttribute("src"),
        "public/illustrations/" + page + "-" + palette + ".svg",
      );
      await art.evaluate((image) => image.decode());
    };
    const checkCenterHeader = async (page) => {
      const refresh = p.locator(".desk-nav").getByRole("button", { name: "刷新" });
      for (const palette of ["ember", "silver"]) {
        await checkIllustration(page, palette);
        for (const width of [1240, 740, 390, 320]) {
          await p.setViewportSize({ width, height: width <= 390 ? 640 : 824 });
          await p.mouse.move(1, 1);
          const fits = await p.locator(".center").evaluate((view) => {
            const bounds = (selector) => view.querySelector(selector).getBoundingClientRect();
            const art = bounds(".service-art");
            const tabs = view.querySelector(".section-tabs");
            return art.width > 140 && art.height > 80 &&
              bounds("h2").right <= art.left && art.bottom <= bounds(".refresh").top &&
              tabs.scrollWidth <= tabs.clientWidth &&
              bounds(".section-tabs").right <= bounds(".refresh").left;
          });
          assert(fits, page + " " + palette + " at " + width);
          assert.equal(await refresh.locator("span").isVisible(), width > 730);
          if (width === 1240 || width === 390)
            await shot(page + "-" + palette + "-" + width);
        }
        await refresh.click();
        await p.setViewportSize({ width: 1240, height: 824 });
        await click("切换配色");
      }
    };
    const checkArtwork = async (page, glyphs) => {
      assert.deepEqual(
        await p
          .locator(".managed .tile i")
          .evaluateAll((icons) => icons.map((icon) => icon.dataset.i)),
        glyphs,
      );
      for (const palette of ["ember", "silver"]) {
        await checkIllustration(page, palette);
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
    assert.equal(await p.locator("html").getAttribute("lang"), "zh-CN");
    if (process.env.XIHE_DEVICES_ONLY) {
      assert.equal(await p.locator(".check-update").count(), 0);
      await require("./device-ui.cjs")(binary, p, click, shot);
      assert.deepEqual(errors, []);
      console.log("PASS two device UIs without a local model");
      return;
    }
    await click("检查应用更新");
    await p.getByText("已是最新版本。").waitFor();
    await click("关闭");
    await p.evaluate(() => {
      window.appUpdate = { version: "0.1.2", notes: "Release notes", installable: true };
    });
    await click("检查应用更新");
    await p.getByText("发现新版本 · 0.1.2").waitFor();
    assert.equal(await p.evaluate(() => window.installVersion), undefined);
    await shot("app-update");
    await click("安装并重启");
    await p.getByText(/正在下载更新.*42%/).waitFor();
    assert.equal(await p.evaluate(() => window.installVersion), "0.1.2");
    await p.keyboard.press("Escape");
    assert(await p.getByRole("button", {name: "关闭", exact: true}).isDisabled());
    await p.evaluate(() => window.failUpdate());
    await p.getByText("Invalid signature").waitFor();
    await click("重试");
    await p.getByText("Release notes").waitFor();
    await click("关闭");
    await p.locator(".compose input[type=file]").setInputFiles({
      name:"test.md",mimeType:"text/markdown",buffer:Buffer.from("attachment-preview"),
    });
    await p.waitForFunction(()=>document.querySelector(".compose textarea").value.includes("attachment-preview"));
    await p.locator(".compose input[type=file]").setInputFiles(resolve("src-tauri/icons/32x32.png"));
    await p.locator(".attachment img").waitFor();
    await p.locator(".attachment button").click();
    const draft = "保留我的草稿 / Keep this draft";
    await p.getByLabel("消息", { exact: true }).fill(draft);
    await click("切换语言");
    await p.getByText("Hi, I’m Xihe", { exact: true }).waitFor();
    assert.equal(await p.locator("html").getAttribute("lang"), "en");
    assert.equal(await p.getByLabel("Message", { exact: true }).inputValue(), draft);
    await click("Check app updates");
    assert(await p.getByRole("button", {name: "Install and restart"}).isDisabled());
    await click("Close");
    assert.deepEqual(await p.locator("nav button").allTextContents(),
      ["Chat", "Tasks", "Devices", "Agents", "Memory & learning", "Marketplace", "Models"]);
    await click("Tasks");
    await click("Add model");
    await p.getByLabel("Model ID").fill("test");
    await p.getByLabel("Service URL").fill("http://example.invalid/v1");
    await click("Save model");
    await p.getByRole("alert").filter({ hasText: "an HTTPS URL" }).waitFor();
    await click("Close");
    await click("Marketplace");
    await p.getByLabel("Search extensions").fill("Proposal Review");
    await p.getByText("Proposal Review", { exact: true }).waitFor();
    await p.setViewportSize({ width: 320, height: 640 });
    assert(await p.locator("#market").evaluate(el => el.scrollWidth <= el.clientWidth));
    await p.reload();
    await p.getByText("Xihe Assistant", { exact: true }).first().waitFor();
    await click("Brainstorm");
    assert.match(await p.getByLabel("Message", { exact: true }).inputValue(), /five distinct ideas/);
    await click("Switch language");
    await p.setViewportSize({ width: 1240, height: 824 });
    await click("新对话");
    await p.getByText("羲和助手", { exact: true }).first().waitFor();
    assert.equal(await p.evaluate(() => localStorage.getItem("xihe.language")), "zh-CN");
    await shot("home");
    assert.deepEqual(await p.locator("nav button").allTextContents(),
      ["对话","任务中心","设备互联","智能体","记忆与学习","扩展市场","模型服务"]);
    await click("记忆与学习");
    await click("长期记忆");
    await p.getByLabel("文件内容").waitFor();
    await checkIllustration("memory", "ember");
    assert.equal(await p.locator("nav .picked").innerText(),"记忆与学习");
    await click("任务中心");
    await p.getByText("先为当前智能体选择模型").waitFor();
    await click("添加模型");
    await p.getByLabel("模型 ID").waitFor();
    await click("关闭");
    await click("对话");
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
    await shot("skill-library");
    await click("技能与版本");
    await p.locator(".skill-details").getByText("/review", {exact:true}).waitFor();
    await click("检查更新");
    await p.getByText("当前已是最新版本").waitFor();
    await click("返回详情");
    await click("导出技能");
    const exported = resolve(skillTemp, "sample");
    const file = resolve(exported, "SKILL.md");
    await p.getByLabel("新目录的绝对路径").fill(exported);
    await click("确认导出");
    await dialog();
    const original = fs.readFileSync(file, "utf8");
    assert.match(original, /name: review/);
    // A local package can have exactly the same display name as a built-in.
    fs.writeFileSync(file, original.replace("name: review", "name: 方案评审"));
    await click("本地导入");
    await p.getByLabel("扩展目录").fill(exported);
    await click("下一步");
    await click("信任并安装");
    await dialog();
    const installed = p.locator(".installed").filter({hasText:"/方案评审"});
    await installed.waitFor();
    await installed.getByText("添加绑定").click();
    await p.getByLabel("仅手动调用").check();
    await p.getByLabel("允许读取附带参考文件").uncheck();
    await p.getByLabel("补充说明").fill("只属于当前智能体");
    await click("保存绑定");
    await dialog();
    await installed.getByText("已停用").waitFor();
    await click("只看当前绑定");
    assert.equal(await p.locator(".installed").count(), 1);
    await click("查看全局技能库");
    await installed.getByText("启用", {exact:true}).click();
    await installed.getByText("停用", {exact:true}).click();
    await installed.getByText("已停用").waitFor();
    await installed.getByText("绑定设置").click();
    assert.equal(await p.getByLabel("补充说明").inputValue(),"只属于当前智能体");
    assert(await p.getByLabel("仅手动调用").isChecked());
    assert(!await p.getByLabel("允许读取附带参考文件").isChecked());
    await click("关闭");
    await installed.getByText("启用", {exact:true}).click();
    await installed.getByText("已启用").waitFor();
    await click("切换语言");
    await click("Chat");
    await click("Skills");
    assert.equal(await p.getByRole("button", {name:"/方案评审"}).locator("small").innerText(), "方案评审");
    await click("Marketplace");
    await p.locator(".tabs button").filter({hasText:"Installed"}).click();
    const builtInReview = p.locator(".installed").getByRole("heading", {name:"Proposal Review", exact:true});
    await builtInReview.waitFor();
    await p.getByLabel("Search extensions").fill("Local");
    await installed.locator(".meta").filter({hasText:"Local"}).waitFor();
    assert.equal(await builtInReview.count(), 0);
    await click("Switch language");
    await p.locator(".tabs button").filter({hasText:"已安装"}).click();
    fs.appendFileSync(file, "\n新增说明\n");
    await installed.getByText("技能与版本").click();
    await click("检查更新");
    await p.locator(".skill-diff").getByText(/SKILL.md/).waitFor();
    await click("确认更新");
    await dialog();
    await installed.getByText(/非默认版本/).waitFor();
    await installed.getByText("已启用").waitFor();
    await installed.getByText("绑定设置").click();
    await shot("skill-binding");
    const versions=p.getByLabel("绑定版本");
    assert.equal(await versions.locator("option").count(),2);
    assert.equal(await versions.evaluate(el=>el.selectedIndex),1);
    await versions.selectOption({index:0});
    assert.equal(await p.getByLabel("补充说明").inputValue(),"");
    await click("保存绑定");
    await dialog();
    await installed.getByText("已停用").waitFor();
    await installed.getByText("移除绑定").click();
    await click("确认移除绑定");
    await dialog();
    await installed.getByText("未绑定").waitFor();
    await installed.getByText("技能与版本").click();
    await click("回滚版本");
    await click("确认回滚");
    await dialog();
    await installed.getByRole("button", {name:"全局卸载"}).click();
    await click("确认全局卸载");
    await dialog();
    assert(fs.readFileSync(file,"utf8").includes("新增说明"));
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
    await p.locator("form select").first().selectOption("anthropic");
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
    await p.locator("form select").first().selectOption("anthropic");
    await p.getByLabel("模型 ID").fill("second-model");
    await click("保存模型");
    await dialog();
    await click("添加模型");
    await p.locator("form select").first().selectOption("gateway");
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
    for (const name of ["代码助手", "分析师", "写作助手"]) {
      await click("新建智能体");
      await p.getByLabel("名称").fill(name);
      if (name === "代码助手") await p.getByLabel("英文名（工作空间目录）").fill("Code Helper");
      assert.equal(await p.locator(".modal textarea").count(), 0);
      await click("保存智能体");
      await dialog();
    }
    assert.equal(await p.evaluate(async () => (await window.rust({op:"load"})).Ok.data.agents.find(a=>a.name==="代码助手").english_name), "code-helper");
    const editor = p.getByLabel("文件内容");
    const fileNav = p.getByRole("tablist", {name:"工作空间文件"});
    const fileTab = async (name, file) => {
      await fileNav.getByRole("tab", {name,exact:true}).click();
      await p.locator(".filename strong").filter({hasText:file}).waitFor();
      await editor.waitFor();
    };
    const saved = () => p.locator("#status").filter({hasText:"已保存"}).waitFor();
    const saveFile = async () => {
      await click("保存文件");
      await saved();
    };
    await click("编辑智能体");
    await p.getByLabel("名称").waitFor();
    assert.equal(await p.locator(".modal textarea").count(), 0);
    await shot("agent-edit");
    await click("关闭");
    await click("添加简介");
    await editor.waitFor();
    assert.equal(await p.locator(".modal").count(),0);
    assert.match(await editor.inputValue(), /{{name}}/);
    await editor.fill("名称：{{name}}\n简介：整理项目资料，跟踪交付进度。\n核对版本差异。");
    await saveFile();
    await click("智能体");
    assert.equal(await p.locator(".managed .clamp").first().innerText(), "整理项目资料，跟踪交付进度。");
    await checkArtwork("agents", ["bot", "code", "trend", "pen"]);
    await click("查看羲和助手的详情");
    await shot("agent-profile");
    await click("编辑智能体");
    await click("研究");
    await click("保存智能体");
    await dialog();
    await p.locator('.agent-bio [data-i="trend"]').waitFor();
    await click("编辑智能体");
    await click("自动");
    await click("保存智能体");
    await dialog();
    await p.locator('.agent-bio [data-i="bot"]').waitFor();
    await click("技能与插件");
    await p.getByRole("button",{name:"绑定设置"}).first().waitFor();
    assert.equal(await p.getByRole("button",{name:"全局卸载"}).count(),0);
    const workspaceDir = await p.evaluate(async () => (await window.rust({op:"read_agent_file",agent:"main",file:"AGENTS.md"})).Ok.directory);
    const folderSkill = resolve(workspaceDir, "skills", "folder-check");
    const extensionBadge = p.locator("header .ext small");
    const marketEnabled = Number(await extensionBadge.innerText());
    const secondSkill = resolve(workspaceDir, "skills", "rust-testing");
    fs.mkdirSync(folderSkill);
    fs.mkdirSync(secondSkill);
    fs.writeFileSync(resolve(folderSkill, "SKILL.md"), "---\nname: rust-dev\ndescription: 编写和重构 Rust 代码，检查错误处理、生命周期与并发安全。\n---\nReview all changes.");
    fs.writeFileSync(resolve(secondSkill, "SKILL.md"), "---\nname: rust-testing\ndescription: 为 Rust 项目补充单元测试和集成测试，覆盖异常路径和边界条件。\n---\nWrite tests.");
    await click("刷新");
    const workspaceSkill = p.locator(".workspace-skill").filter({hasText:"rust-dev"});
    const workspaceSummary = p.locator(".workspace-skills .addon-heading");
    await workspaceSummary.getByText(/已启用 2 项，共 2 项/).waitFor();
    const marketCard = p.locator(".center .card.installed:not(.workspace-skill)").first();
    for (const card of [workspaceSkill, marketCard]) {
      await card.locator(".cardhead .tile").waitFor();
      await card.locator(".cardhead .identity .meta").waitFor();
      await card.locator("p.clamp").waitFor();
      await card.locator(".pin .active").waitFor();
    }
    await workspaceSkill.getByText("技能 /rust-dev", {exact:true}).waitFor();
    assert.equal(await workspaceSkill.locator(".binding-actions").count(),0);
    await workspaceSummary.getByRole("button",{name:"技能目录"}).click();
    await p.locator("#skill-directory").getByText("agents/main/skills/").waitFor();
    await workspaceSummary.getByRole("button",{name:"技能目录"}).click();
    await p.locator("#skill-directory").waitFor({state:"hidden"});
    assert.equal(Number(await extensionBadge.innerText()), marketEnabled + 2);
    await workspaceSkill.getByRole("button",{name:"停用",exact:true}).click();
    await workspaceSkill.getByText("已停用").waitFor();
    assert(fs.existsSync(resolve(folderSkill, "disabled")));
    assert.equal(Number(await extensionBadge.innerText()), marketEnabled + 1);
    await workspaceSummary.getByText(/已启用 1 项，共 2 项/).waitFor();
    await click("智能体");
    const mainCard = p.locator(".managed .card").filter({has:p.getByRole("button",{name:"查看羲和助手的详情"})});
    const countLink = mainCard.locator(".agent-actions .bindings").filter({hasText:"扩展"});
    const marketBound = await p.evaluate(async () => Object.keys((await window.rust({op:"load"})).Ok.data.agents.find(a=>a.id==="main").bindings ?? {}).length);
    assert.equal(await countLink.locator("span").innerText(), (marketEnabled+1)+"/"+(marketBound+2));
    await countLink.click();
    await workspaceSkill.getByRole("button",{name:"启用",exact:true}).click();
    await workspaceSkill.getByText("已启用").waitFor();
    assert(!fs.existsSync(resolve(folderSkill, "disabled")));
    assert.equal(Number(await extensionBadge.innerText()), marketEnabled + 2);
    const cardStyle = card => card.evaluate(async el => {
      await Promise.allSettled(el.getAnimations({subtree:true}).map(animation=>animation.finished));
      const css = getComputedStyle(el);
      const button = getComputedStyle(el.querySelector(".cardhead .get"));
      return [css.width, css.borderRadius, css.background, css.padding, button.color, button.height];
    });
    await p.mouse.move(1,1);
    assert.deepEqual(await cardStyle(workspaceSkill),await cardStyle(marketCard));
    await workspaceSummary.evaluate(el=>el.scrollIntoView({block:"start"}));
    await shot("agent-skills");
    await p.setViewportSize({width:390,height:844});
    await click("切换配色");
    await workspaceSummary.evaluate(el=>el.scrollIntoView({block:"start"}));
    await p.mouse.move(1,1);
    assert.deepEqual(await cardStyle(workspaceSkill),await cardStyle(marketCard));
    await shot("agent-skills-compact");
    assert(await p.locator(".workspace-skills").evaluate(el=>el.scrollWidth<=el.clientWidth));
    await click("切换配色");
    await p.setViewportSize({width:1240,height:824});
    fs.rmSync(folderSkill,{recursive:true});
    fs.rmSync(secondSkill,{recursive:true});
    await click("刷新");
    await workspaceSkill.waitFor({state:"detached"});
    assert.equal(Number(await extensionBadge.innerText()), marketEnabled);
    await click("工作空间");
    await editor.waitFor();
    assert.equal(await p.locator("nav .picked").innerText(),"智能体");
    assert.equal(await fileNav.getByRole("tab").count(),7);
    const soul = "## 表达风格\n用自然、简洁的中文交流，先说结论。\n需要解释时，用具体的例子说明。\n\n## 判断原则\n- 重要判断先列依据。\n- 有多种方案时，给出建议并解释取舍。\n\n## 行为边界\n- 删除文件或对外发送前，先征得用户同意。\n- 不在群聊中透露用户的私人信息。";
    await editor.fill(soul);
    await editor.blur();
    await p.mouse.move(1,1);
    await shot("agent-files");
    await click("预览");
    await click("切换语言");
    assert.equal(await p.locator("#reader h2").count(),3);
    await click("Switch language");
    await click("切换配色");
    await shot("agent-files-preview");
    await click("切换配色");
    await click("编辑");
    await click("专注模式");
    assert(!(await p.locator("aside").isVisible()));
    await p.keyboard.press("Escape");
    await p.locator("aside").waitFor();
    await fileTab("用户偏好","USER.md");
    await click("查看生效范围");
    await p.locator(".helpbox").filter({hasText:"暂停学习后仍然生效"}).waitFor();
    await p.keyboard.press("Escape");
    await editor.fill("甲".repeat(1400));
    await editor.evaluate(el=>{el.scrollTop=el.scrollHeight});
    await p.waitForFunction(()=>{
      const mirror=document.querySelector("#mirror");
      const text=document.querySelector("#plain textarea");
      return text.scrollTop>0 && Math.abs(text.scrollTop-mirror.scrollTop)<2;
    });
    assert(await p.getByRole("button", {name:"保存文件"}).isDisabled());
    await click("撤销修改");
    await fileTab("人格","SOUL.md");
    assert.equal(await editor.inputValue(),soul);
    const switchAgent = async (name) => {
      await click("当前智能体");
      await p.locator(".agentsMenu").getByText(name,{exact:true}).click();
      await p.locator("#space .hero p").filter({hasText:name}).waitFor();
      await editor.waitFor();
    };
    await switchAgent("分析师");
    assert.notEqual(await editor.inputValue(),soul);
    await editor.fill("分析师独立草稿");
    await editor.evaluate(el => el.setSelectionRange(1, 3));
    await click("切换语言");
    const englishEditor = p.getByLabel("File contents");
    assert.equal(await englishEditor.inputValue(), "分析师独立草稿");
    assert.deepEqual(await englishEditor.evaluate(el => [el.selectionStart, el.selectionEnd]), [1, 3]);
    assert.equal(await p.getByLabel("Current agent", { exact: true }).innerText(), "分析师");
    await click("Switch language");
    assert.equal(await editor.inputValue(), "分析师独立草稿");
    await switchAgent("羲和助手");
    assert.equal(await editor.inputValue(),soul);
    await p.keyboard.press("Meta+s");
    await saved();
    await switchAgent("分析师");
    assert.equal(await editor.inputValue(),"分析师独立草稿");
    await click("撤销修改");
    await switchAgent("羲和助手");
    await fileTab("工作规则","AGENTS.md");
    await editor.fill("未保存规则");
    await click("任务中心");
    await click("智能体");
    await click("工作空间");
    await editor.waitFor();
    assert.equal(await editor.inputValue(),"未保存规则");
    const rule = await p.evaluate(()=>window.rust({op:"read_agent_file",agent:"main",file:"AGENTS.md"}));
    assert(rule.Ok);
    const otherWrite = await p.evaluate(previous=>window.rust({op:"save_agent_file",agent:"main",file:"AGENTS.md",previous,body:"外部变更"}),rule.Ok.body);
    assert(otherWrite.Ok);
    await click("保存文件");
    await p.locator(".file-conflict").waitFor();
    assert.equal(await editor.inputValue(),"未保存规则");
    await click("载入磁盘版本");
    assert.equal(await editor.inputValue(),"外部变更");
    await click("切换语言");
    await click("Restore edits");
    await click("Switch language");
    assert.equal(await editor.inputValue(),"未保存规则");
    await editor.fill(rule.Ok.body);
    await click("保存文件");
    await p.waitForFunction(()=>!document.querySelector("#status.changed"));
    await fileTab("每日日志","memory/");
    const date=p.getByLabel("日志日期");
    const today=await date.inputValue();
    await editor.fill("今天核对过月面探测计划。");
    await click("前一天");
    await p.waitForFunction(s=>document.querySelector("#day")?.value && document.querySelector("#day").value!==s,today);
    assert.doesNotMatch(await editor.inputValue(), /月面探测/);
    await p.getByLabel("其他日期的草稿").selectOption(today);
    await p.waitForFunction(s=>document.querySelector("#day")?.value===s,today);
    assert.match(await editor.inputValue(),/月面探测/);
    await saveFile();
    await p.setViewportSize({width:390,height:640});
    assert(await p.locator("#space").evaluate(el=>el.scrollWidth <= el.clientWidth));
    assert.equal(await p.locator("nav .picked").innerText(),"记忆与学习");
    await checkIllustration("memory", "ember");
    await shot("daily-mobile");
    await click("工作空间");
    await editor.waitFor();
    await p.waitForFunction(()=>{
      const tab=document.querySelector("#space .tabs .current").getBoundingClientRect();
      const tabs=document.querySelector("#space .tabs").getBoundingClientRect();
      return tab.left>=tabs.left && tab.right<=tabs.right;
    });
    assert(await p.locator(".section-tabs").evaluate(el=>el.scrollWidth<=el.clientWidth));
    await shot("agent-files-mobile");
    await click("全部文件");
    await p.locator(".filelist").getByText("人格").click();
    await date.waitFor({state:"hidden"});
    assert.equal(await editor.inputValue(),soul);
    await p.setViewportSize({width:390,height:844});
    await shot("agent-files-compact");
    await p.setViewportSize({width:1240,height:824});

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
    // External edits are picked up when opening the menu, even without a settings refresh.
    fs.mkdirSync(folderSkill);
    fs.writeFileSync(resolve(folderSkill, "SKILL.md"), "---\nname: folder-check\ndescription: Check a sample\n---\nReview all totals.");
    await p.getByLabel("消息").fill("/");
    const folderOption = p.getByRole("button", {name:"/folder-check"});
    await folderOption.waitFor();
    await p.getByLabel("消息").fill("");
    fs.writeFileSync(resolve(folderSkill, "disabled"), "");
    await click("切换语言");
    await click("Skills");
    await folderOption.waitFor({state:"detached"});
    fs.rmSync(folderSkill,{recursive:true});
    assert.equal(await p.getByRole("button", {name:"/review"}).locator("small").innerText(), "Proposal Review");
    await click("Switch language");
    await p.getByLabel("消息").fill("/");
    await click("/review");
    assert.equal(await p.getByLabel("消息").inputValue(), "/review ");
    await p.getByLabel("消息").fill("/review 验证交付");
    await click("发送");
    await p.getByText(/review · 显式调用/).waitFor();
    await p.locator(".feedback").waitFor();
    assert.match(requests.at(-1).messages[0].content, /待评审内容/);
    assert.match(requests.at(-1).messages[0].content, /重要判断先列依据/);
    assert.match(requests.at(-1).messages[0].content, /核对版本差异/);
    assert.equal(requests.at(-1).tools?.length || 0, 0);
    assert.equal(JSON.parse(requests.at(-1).messages.at(-1).content).arguments, "验证交付");
    await click("新对话");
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
      await p.getByRole("button", {name:"清除进化数据"}).waitFor();
      await click("关闭");
      await p.setViewportSize({width:1240,height:824});
      await click("切换语言");
      await click("Local model evolution");
      await click("Clear evolution data");
      assert.equal(await p.locator(".modal .save").innerText(), "Delete evolution data");
      await click("Close");
      await click("Switch language");
      await evolve.click();
      await click("清除进化数据");
      await click("确认清除");
      await directory.waitFor();
      assert.equal(await directory.inputValue(), "");
      assert.equal(await p.getByLabel("教师模型目录").count(), 0);
      await click("关闭");
      await click("对话");
    } else {
      assert.equal(await p.getByText("加入训练集").count(), 0);
    }
    await askClock(2);
    await helpful();
    await click("学习记录");
    await p.getByText("待验证", { exact: true }).waitFor();
    await p.locator(".learn-source").filter({hasText:"现在几点？"}).click();
    await dialog();
    await p.locator(".question").filter({hasText:"现在几点？"}).waitFor();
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
    const transitions = (await p.locator(".learn-transition").allTextContents()).join(" ");
    assert.match(transitions, /产生候选[^#]+#\d+、#\d+/);
    assert.match(transitions, /启用 v1 · 依据 #\d+/);
    await shot("learning");
    await p.locator(".learn-transition").filter({hasText:"产生候选"}).scrollIntoViewIfNeeded();
    await shot("learning-evidence");
    await p.setViewportSize({ width: 390, height: 520 });
    assert(await p.locator(".modal").evaluate((el) => el.scrollWidth <= el.clientWidth));
    await shot("learning-compact");
    await click("回滚流程");
    await click("确认回滚");
    await p.getByText("已回滚", { exact: true }).waitFor();
    await p.locator(".learn-transition").filter({hasText:"手动回滚"}).waitFor();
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
    await shot("learning-history");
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
    await shot("skill-library-mobile");
    assert(await p.locator("#market").evaluate(el=>el.scrollWidth<=el.clientWidth));
    await click("全局卸载");
    await click("确认全局卸载");
    await dialog();
    assert.equal(await p.locator(".item").count(), 1);
    await p.setViewportSize({width:1240,height:824});
    await click("记忆与学习");
    await click("新记忆");
    await p.getByRole("dialog",{name:"新建模型专属记忆"}).waitFor();
    await p.getByLabel("记忆标题").fill("发布环境");
    await p.getByLabel("记忆内容").fill("预发布环境使用蓝色标记，验证完成再切换到线上。");
    await p.getByLabel("优先引用这条记忆").check();
    await click("保存并启用");
    await dialog();
    await shot("agent-memory");
    await checkCenterHeader("memory");
    await click("当前智能体");
    await p.locator(".agentsMenu").getByText("分析师",{exact:true}).click();
    await p.getByText("还没有模型专属记忆").waitFor();
    assert.equal(await p.getByText("发布环境",{exact:true}).count(),0);
    await click("当前智能体");
    await p.locator(".agentsMenu").getByText("羲和助手",{exact:true}).click();
    await p.getByText("发布环境",{exact:true}).waitFor();
    await click("长期记忆");
    await editor.fill("原来保留的草稿");
    await click("记忆与学习");
    // Hold the actual read response until the workspace has switched language.
    await p.evaluate(() => {
      const core = window.__TAURI__.core;
      const invoke = core.invoke;
      core.invoke = async (cmd, args) => {
        if (args.request?.op !== "read_agent_file") return invoke(cmd, args);
        core.invoke = invoke;
        const result = await invoke(cmd, args);
        await new Promise(resolve => { window.resumeRead = resolve; });
        return result;
      };
    });
    await click("复制到共享记忆");
    await p.waitForFunction(() => typeof window.resumeRead === "function");
    await click("切换语言");
    await p.getByText("Reading file…", {exact:true}).waitFor();
    await p.evaluate(() => window.resumeRead());
    await p.getByLabel("File contents").waitFor();
    await click("Switch language");
    await editor.waitFor();
    assert.match(await editor.inputValue(), /原来保留的草稿\n\n## 发布环境/);
    await saveFile();
    await click("记忆与学习");
    await click("长期记忆");
    await editor.waitFor();
    assert.match(await editor.inputValue(), /预发布环境使用蓝色标记/);
    await click("智能体");
    await click("查看羲和助手的详情");
    await click("技能与插件");
    await click("新技能");
    await p.getByLabel("技能名").fill("交付检查");
    await p.getByLabel("适用场景与步骤").fill("先核对版本和变更范围，然后列出验收证据与回滚方式。");
    await click("保存并启用");
    await dialog();
    await p.getByText("/交付检查",{exact:true}).waitFor();
    await shot("agent-custom-skill");
    await click("发布到全局库");
    await p.getByRole("dialog").getByText(/先核对版本和变更范围/).waitFor();
    await click("确认发布");
    await dialog();
    await click("记忆与学习");
    await click("待审核");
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
    await p.getByText("暂无待审核的草稿").waitFor();
    await click("关闭复盘");
    await p.getByRole("button",{name:"开启复盘"}).waitFor();
    await click("新对话");
    await p.getByLabel("消息").fill("请做交付检查");
    await click("发送");
    await click("匹配正确");
    await p.getByText("已标记 · 匹配正确").waitFor();
    await click("新对话");
    await p.getByLabel("消息").fill("/交付检查+");
    await click("/验收清单");
    assert.equal(await p.getByLabel("消息").inputValue(), "/交付检查+验收清单 ");
    await p.getByLabel("消息").fill("/交付检查+验收清单 上线方案");
    await click("发送");
    await p.getByText(/第 2 . 2 步/).waitFor();
    await p.locator(".feedback").waitFor();
    const lastStep = JSON.parse(requests.at(-1).messages.at(-1).content);
    assert.equal(lastStep.command, "/验收清单");
    assert.equal(lastStep.arguments, "上线方案");
    assert.equal(lastStep.previous_result, "已完成");
    await click("记忆与学习");
    await click("效果评测");
    await p.locator(".skill-stats summary").click();
    await p.locator(".skill-metrics").filter({hasText:"100% · 1/1"}).first().waitFor();
    assert.match(await p.locator(".skill-stats").innerText(), /3 次 · 自动 1/);
    await shot("skill-metrics");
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
    await click("任务中心");
    await shot("task-overview");
    await checkCenterHeader("tasks");
    await p.setViewportSize({width:390,height:520});
    assert(await p.locator(".center").evaluate(el=>el.scrollWidth<=el.clientWidth));
    assert.equal(await p.locator("header").count(),1);
    await p.getByRole("button",{name:"管理看板"}).scrollIntoViewIfNeeded();
    await shot("task-compact-bottom");
    await p.locator(".center").evaluate(el=>el.scrollTop=0);
    await p.getByRole("button",{name:"新建任务"}).waitFor();
    await shot("task-compact");
    await p.setViewportSize({width:1240,height:824});
    await click("新建任务");
    await click("看板作业");
    await p.getByLabel("交付要求").waitFor();
    await click("会话任务");
    await p.getByLabel("任务内容").waitFor();
    await click("关闭");
    await click("任务看板");
    await click("开启后台");
    await p.getByRole("button",{name:"关闭后台"}).waitFor();
    await click("关闭后台");
    await p.getByRole("button",{name:"开启后台"}).waitFor();
    await click("新建作业");
    await p.getByLabel("交付要求").fill("整理交接记录");
    await p.getByLabel("本地验收").selectOption("contains");
    await p.getByLabel("预期交付内容").waitFor();
    await p.getByLabel("本地验收").selectOption("");
    await p.getByLabel("资料副本（可选）").fill("发布计划已确定");
    if (process.env.XIHE_TEST_WORKER) {
      await click("提交作业");
      await dialog();
      await p.getByRole("button",{name:"通过验收"}).waitFor({timeout:12000});
      await click("查看或刷新成长报告");
      await p.getByText("最近 20 次验收", {exact:true}).waitFor();
      await shot("studio-board");
      await click("任务概览");
      await p.getByRole("button",{name:"通过验收"}).waitFor();
      await shot("task-review");
      await click("通过验收");
      await p.locator(".task-totals").filter({hasText:"已结束1"}).waitFor();
      await click("执行记录");
      await p.locator(".board-row small").filter({hasText:"已验收"}).waitFor();
    } else {
      await click("关闭");
    }
    await click("任务概览");
    await click("新建任务");
    await p.getByLabel("任务内容").fill("汇总今日交付");
    await p.getByLabel("定时执行").check();
    await click("保存计划");
    await dialog();
    await p.getByText("汇总今日交付").waitFor();
    assert.equal(await p.locator(".section-tabs .selected").innerText(),"任务计划");
    await click("任务概览");
    await p.locator(".run-line").filter({hasText:"汇总今日交付"}).click();
    await click("暂停计划");
    await p.getByRole("button",{name:"恢复计划"}).waitFor();
    await p.getByText("单次 · 已暂停").waitFor();
    await shot("work-tasks");
    await click("删除计划");
    await click("确认删除");
    await dialog();
    await click("新建任务");
    await p.getByLabel("任务内容").fill("工作日核对");
    await p.getByLabel("定时执行").check();
    await p.getByLabel("执行频率").selectOption("weekdays");
    await p.getByLabel("本地执行时间").fill("09:17");
    await click("保存计划");
    await dialog();
    await p.getByText(/周一至周五 09:17/).waitFor();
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
    await click("任务中心");
    await click("执行记录");
    await p.locator(".run-line").filter({hasText:"审查上线风险"}).filter({hasText:"手动任务"}).waitFor();
    await shot("task-records");
    await p.locator(".run-line").filter({hasText:"审查上线风险"}).click();
    await p.getByText("分析师 · 查看协作意见").waitFor();
    const currentRules = async () => (await p.evaluate(()=>window.rust({op:"read_agent_file",agent:"main",file:"AGENTS.md"}))).Ok.body;
    const beforeChanges = await currentRules();
    for (const decision of ["允许一次","拒绝"]) {
      await click("新对话");
      await p.getByLabel("消息").fill("写入一次文件");
      await click("发送");
      await p.locator(".mcp-approval pre").filter({hasText:"仅一次。"}).waitFor();
      await click(decision);
      await p.locator(".feedback").waitFor();
      assert.equal(await currentRules(),beforeChanges+"仅一次。");
    }
    await click("智能体");
    await click("查看羲和助手的详情");
    await click("工具与权限");
    await click("配置工具");
    assert.equal(await p.getByLabel("对话和手动任务文件权限").inputValue(), "ask");
    await p.getByLabel("对话和手动任务文件权限").selectOption("all");
    assert.equal(await p.getByLabel("无人值守文件权限").inputValue(), "own");
    await p.getByLabel("授权外部目录（每行一个）").fill(skillTemp);
    await p.getByLabel("添加服务").selectOption("json");
    await p.getByLabel("服务配置").fill(JSON.stringify({mcpServers:{
      docs:{url:"http://127.0.0.1:"+demo.address().port+"/mcp", headers:{Authorization:"Bearer demo-session"}},
      offline:{command:"not-a-real-program",args:[]}
    }}));
    await click("导入配置");
    await p.getByText("offline",{exact:true}).waitFor();
    const docsService = p.locator(".mcp-service").filter({hasText: "docs"});
    assert(!await docsService.getByLabel("已停用", {exact:true}).isChecked());
    assert(await p.locator(".mcp-service").last().getByRole("button",{name:"发现工具"}).isDisabled());
    await click("发现工具");
    await p.getByText(/测试通过.*2025-06-18/).waitFor();
    await p.getByLabel(/工具.*echo/).check();
    await docsService.getByLabel("已启用", {exact:true}).uncheck();
    await docsService.getByLabel("已停用", {exact:true}).check();
    assert(await docsService.getByLabel("已启用", {exact:true}).isChecked());
    assert(!await p.getByLabel("自动调用",{exact:true}).isChecked());
    await click("重新连接");
    await p.getByText(/测试通过.*2025-06-18/).waitFor();
    await shot("work-mcp");
    await p.setViewportSize({width:390,height:520});
    assert(await p.locator(".modal").evaluate(el=>el.scrollWidth<=el.clientWidth));
    await p.setViewportSize({width:1240,height:824});
    await p.getByLabel("允许桌面操作").check();
    await click("保存工具权限");
    await dialog();
    await p.getByText("已授权打开指定应用与新建草稿").waitFor();
    for (const decision of ["拒绝", "允许一次"]) {
      await click("新对话");
      await p.getByLabel("消息").fill("执行回显");
      await click("发送");
      await p.locator(".mcp-approval pre").filter({hasText:"42"}).waitFor();
      assert.equal(mcpCalls,0);
      await click(decision);
      await p.locator(".answer").filter({hasText:decision==="拒绝"?"未批准":"已收到回显"}).waitFor();
      const trace = p.locator(".trajectory").last();
      await trace.locator("summary").click();
      await trace.getByText(decision==="拒绝"?"已拒绝，未执行":"mcp_docs_echo · 成功",{exact:false}).waitFor();
      assert(!(await trace.textContent()).includes('"value":42'));
      const latest = await p.evaluate(async () => (await window.rust({op:"load"})).Ok.learning.main.entries[0]);
      assert.equal(latest.denied, decision==="拒绝" ? 1 : 0);
      assert.equal(latest.tool_errors, 0);
      if (decision==="拒绝") await shot("tool-refusal-trace");
    }
    assert.equal(mcpCalls,1);
    await click("新对话");
    await p.getByLabel("消息").fill("创建一个校稿助手");
    await click("发送");
    await p.locator(".answer").filter({hasText:"proofreader"}).waitFor();
    assert.equal(await p.locator(".mcp-approval").count(), 0);
    const creationTrace = p.locator(".trajectory").last();
    await creationTrace.locator("summary").click();
    for (const reason of ["目录名须为小写英文名","智能体目录已登记","请指定智能体目录并使用 kind=directory"])
      await creationTrace.getByText("create · 执行失败 · "+reason,{exact:false}).waitFor();
    assert(!(await creationTrace.textContent()).includes("agents/proofreader"));
    const createdAgents = await p.evaluate(async () => (await window.rust({op:"load"})).Ok.data.agents.filter(a=>a.name==="校稿员"));
    assert.equal(createdAgents.length, 1);
    assert.equal(createdAgents[0].english_name, "proofreader");
    const rules = await p.evaluate(agent=>window.rust({op:"read_agent_file",agent,file:"AGENTS.md"}),createdAgents[0].id);
    assert.equal(rules.Ok.body, "保留原意，逐条核实数字。");
    assert.match(rules.Ok.directory, /proofreader$/);
    await click("新对话");
    await p.getByLabel("消息").fill("追加校稿规则");
    await click("发送");
    await p.locator(".answer").filter({hasText:"saved"}).waitFor();
    assert.equal(await p.locator(".mcp-approval").count(), 0);
    await click("新对话");
    await p.getByLabel("消息").fill("读取校稿规则");
    await click("发送");
    await p.locator(".answer").filter({hasText:"交付前核实日期。"}).waitFor();
    assert.equal(await p.locator(".mcp-approval").count(),0);
    await click("智能体");
    await click("查看羲和助手的详情");
    const wasConnected = connections;
    const preview = p.locator(".capabilities");
    await preview.locator("summary").click();
    const savedConfig = await preview.innerText();
    assert.match(savedConfig, /授权外部目录（每行一个） · 1/);
    assert.match(savedConfig, /MCP docs · 上次核对/);
    assert.match(savedConfig, /docs \/ echo · 逐次审批/);
    assert.doesNotMatch(savedConfig, /demo-session/);
    assert.equal(mcpCalls,1);
    assert.equal(connections,wasConnected);
    await shot("capabilities");
    await click("消息渠道");
    await click("工作区自检");
    await p.waitForFunction(()=>Array.from(document.querySelectorAll("textarea")).some(el=>el.value.includes("SQLite ok")));
    await click("连接渠道");
    await p.locator(".modal select").selectOption("weixin");
    await p.getByLabel("iLink 机器人令牌").waitFor();
    await p.locator(".modal select").selectOption("feishu_app");
    await p.getByLabel("飞书会话与发送者",{exact:false}).waitFor();
    await p.locator(".modal select").selectOption("feishu");
    await p.getByLabel("机器人 Webhook 地址").waitFor();
    await click("关闭");
    await p.setViewportSize({width:390,height:520});
    await click("打开导航");
    await click("记忆与学习");
    await click("效果评测");
    await p.locator(".skill-stats summary").click();
    assert(await p.locator(".skill-stats").evaluate(el=>el.scrollWidth<=el.clientWidth));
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
    await click("关闭");
    await p.setViewportSize({width:1240,height:824});
    await click("切换语言");
    await click("Extensions");
    await click("New skill");
    const skillName = p.getByLabel("Skill name", {exact:true});
    const example = (await skillName.getAttribute("placeholder")).replace(/^e\.g\. /, "");
    await skillName.fill(example);
    await p.getByLabel("When to use it and steps to follow").fill("Check the report.");
    await click("Save and enable");
    await dialog();
    await p.getByText("/" + example, {exact:true}).waitFor();
    await click("Switch language");
    // A paused plan keeps its recipient and each peer's original model after switches.
    const {channelId, peerLabel} = await p.evaluate(async () => {
      const call = async request => {
        const result = await window.rust(request);
        if (result.Err) throw new Error(result.Err);
        return result.Ok;
      };
      const {data} = await call({op:"load"});
      const agent = data.agents.find(a => a.id === "main");
      const model = data.models.find(m => m.name === "demo").id;
      const other = data.models.find(m => m.name === "second-model").id;
      const select = model => call({op:"save_agent", agent:{...agent, model}});
      const connect = model => call({op:"channel", agent:"main", model, service:"feishu",
        secret:"https://open.feishu.cn/open-apis/bot/v2/hook/" + model, chat:""});
      await select(model);
      const {channels} = await connect(model);
      const peer = (await call({op:"save_agent", agent:{name:"计划核对员",model}})).data.agents.at(-1);
      const desk = action => call({op:"desk", agent:"main", model, action});
      const created = await desk({kind:"schedule", delay:60, minutes:60,
        plan:{text:"核对计划渠道", peers:[peer.id + ":" + model], deliver:true}});
      const plans = created.data.desks.find(d => d.agent === "main" && d.model === model).schedules;
      await desk({kind:"manage", id:plans.at(-1).id, delete:false});
      await call({op:"save_agent", agent:{...peer, model:other}});
      await select(other);
      await connect(other);
      return {
        channelId: channels.find(c => c.model === model && c.primary).id,
        peerLabel: "计划核对员 · demo · " + data.models.find(m => m.id === model).base + " · #" + model.slice(0,8)
      };
    });
    await p.reload();
    await click("任务中心");
    await click("任务计划");
    await p.locator(".desk-top").filter({hasText:"second-model"}).waitFor();
    await p.locator(".desk-entry").filter({hasText:peerLabel}).waitFor();
    for (const action of ["恢复并立即补跑一次", "确认渠道并恢复"]) {
      const prompted = p.waitForEvent("dialog");
      const clicked = click(action);
      const confirmation = await prompted;
      const message = confirmation.message();
      if (action === "确认渠道并恢复") await confirmation.accept();
      else await confirmation.dismiss();
      await clicked;
      assert(message.includes("\ndemo · ") && message.includes("\nfeishu · #" + channelId.slice(0,8)), message);
      assert(message.includes(peerLabel), message);
      assert.doesNotMatch(message, /second-model|hook\//);
    }
    await p.getByRole("button", {name:"暂停计划"}).waitFor();
    assert.deepEqual(errors, []);
    console.log(
      "PASS Xihe sidebar, agent details, avatar, task overview, execution records, agent workspace, document drafts, conflict resolution, Markdown preview, learning, feedback, validation, rollback, pause, clear, themes, shortcuts, agent/model switching, skill menu, per-agent binding, pinned versions, unbinding, publication, export, reimport, update, rollback, search, marketplace, plugin invocation, mobile layout, uninstall, memory, reviewed drafts, collaboration, scheduling, desktop permissions, MCP discovery, single-call approval and channel configuration",
    );
  } catch (e) {
    if (p && !p.isClosed()) {
      await p.screenshot({ path: "target/failed.png" }).catch(()=>{});
      console.log((await p.locator("body").innerText()).slice(0, 410));
    }
    throw e;
  } finally {
    if (browser) await browser.close();
    server.close();
    demo.close();
    fs.rmSync(skillTemp, {recursive:true, force:true});
    host.stdin.end();
    host.kill();
  }
}
run().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
