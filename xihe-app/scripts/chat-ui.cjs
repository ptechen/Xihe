const assert = require("node:assert/strict");

// Deterministic IPC delays and faults, without a live model or installation.
exports.setup = () => {
  const turn = (i) => ({
    question: "问题" + i,
    answer: "答案" + i,
    trace: [{ kind: "finished", elapsed_ms: i }],
  });
  const rooms = ["甲", "乙", "运行", "历史"].map((id, i) => ({
    id,
    title: id,
    agent: "main",
    turns: Array.from({ length: [1000, 1, 20, 32][i] }, (_, i) => turn(i)),
  }));
  const snap = {
    runtime: "test",
    revision: 1,
    data: {
      agents: [
        { name: "羲和助手", id: "main", model: "one" },
        { name: "乙助手", id: "b", model: "two" },
      ],
      models: [
        { name: "模型一", id: "one" },
        { name: "模型二", id: "two" },
      ],
      rooms,
    },
    archived: [],
    busy: ["运行"],
    cli: false,
    node: false,
    unlocked: [],
    desktop: true,
  };
  const test = (window.testState = { snap, calls: [], mode: "active" });
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  class Channel {
    constructor(onmessage) {
      this.onmessage = onmessage;
    }
  }
  const invoke = async (cmd, { request, updates } = {}) => {
    if (cmd === "desktop_version") return "0.1.0";
    if (cmd === "check_app_update")
      return { version: "0.2.0", notes: "", installable: true };
    if (cmd === "subscribe_room") {
      test.calls.push(cmd);
      updates.onmessage({ kind: "full", cursor: "a", turn: turn(42) });
      while (test.mode === "active") {
        await sleep(180);
        updates.onmessage({ kind: "append", cursor: "b", text: "追加" });
      }
      if (test.mode === "fail") throw "推送中断";
      return;
    }
    if (cmd !== "dispatch") return;
    const focus = request.room;
    if (request.op === "view") request = request.request;
    test.calls.push(request.op);
    switch (request.op) {
      case "load":
        if (test.failLoad) throw "更新会话失败";
        {
          const projected = structuredClone(snap);
          for (const r of projected.data.rooms) {
            if (r.id === focus) continue;
            r.turns = [];
            projected.archived.push(r.id);
          }
          return projected;
        }
      case "status":
        if (test.mode === "fail") throw "连接中断";
        if (test.mode === "done") return null;
        return turn(test.calls.length);
      case "room_page":
        if (request.ids[0] === "历史") await sleep(250);
        return rooms.filter((r) => request.ids.includes(r.id));
      case "send":
        await new Promise((resolve) => (test.accept = resolve));
        return request.room;
      default:
        throw "Unexpected " + request.op;
    }
  };
  window.__TAURI__ = { core: { Channel, invoke } };
};

exports.check = async (p, click) => {
  const open = (name) => p.locator('.room-link[title="' + name + '"]').click();
  const input = p.locator(".compose textarea");
  const messages = p.locator("#messages");
  const atEnd = () =>
    p.waitForFunction(() => {
      const el = document.getElementById("messages");
      return (
        el.scrollTop > 0 && el.scrollHeight - el.clientHeight - el.scrollTop < 2
      );
    });
  await open("甲");
  await atEnd();
  assert.equal(await p.locator("article").count(), 40);
  assert.equal(await p.locator(".question").first().innerText(), "问题960");
  assert.equal(await p.locator(".trajectory li").count(), 0);
  await p.locator(".trajectory summary").last().click();
  await p.locator(".trajectory li").first().waitFor();
  await messages.evaluate((el) => (el.scrollTop = 0));
  await p.waitForFunction(
    () => document.querySelectorAll("article").length === 80,
  );
  await p.locator(".latest-message").click();
  await atEnd();
  await input.fill("甲的草稿");
  await input.evaluate((el) => el.setSelectionRange(1, 2));
  await open("甲");
  assert.equal(await input.inputValue(), "甲的草稿");
  await open("乙");
  assert.equal(await input.inputValue(), "");
  await open("甲");
  await p.waitForFunction(
    () => document.querySelector(".compose textarea").selectionStart === 1,
  );
  await click("模型服务");
  await p.locator(".who").click();
  await p.locator(".agentsMenu button").filter({ hasText: "乙助手" }).click();
  await click("对话");
  assert.equal(await input.inputValue(), "");
  await open("甲");
  await click("发送");
  await p.waitForFunction(() => !!window.testState.accept);
  await open("乙");
  await input.fill("乙的下一条");
  await p.evaluate(() => window.testState.accept());
  await p.waitForTimeout(100);
  assert.equal(await input.inputValue(), "乙的下一条");
  await open("甲");
  assert.equal(await input.inputValue(), "");
  await open("历史");
  await open("乙");
  await p.waitForTimeout(350);
  assert.equal(await p.locator(".answer").count(), 1);
  await open("历史");
  await p.locator(".answer").last().waitFor();
  assert.equal(await p.locator(".answer").count(), 32);
  await atEnd();
  for (let i = 0; i < 4; i++) {
    await open("乙");
    await open("运行");
  }
  await atEnd();
  await messages.evaluate((el) => (el.scrollTop = 300));
  await p.waitForTimeout(850);
  const polls = await p.evaluate(
    () => window.testState.calls.filter((op) => op === "subscribe_room").length,
  );
  assert.equal(polls, 1);
  assert.match(await p.locator(".answer").last().innerText(), /答案42追加/);
  assert.equal(await messages.evaluate((el) => el.scrollTop), 300);
  await p.evaluate(() => (window.testState.mode = "fail"));
  await p.locator(".sync-issue").waitFor({ timeout: 9000 });
  await p.evaluate(() => {
    window.testState.mode = "done";
    window.testState.snap.busy = [];
    window.testState.failLoad = true;
  });
  await click("重试");
  await p.locator(".sync-issue").filter({ hasText: "更新会话失败" }).waitFor();
  await p.evaluate(() => (window.testState.failLoad = false));
  await click("重试");
  await p.getByRole("button", { name: "发送", exact: true }).waitFor();
  await open("乙");
  await input.fill("");
  await p.locator(".compose input[type=file]").setInputFiles({
    name: "sample.png",
    mimeType: "image/png",
    buffer: Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=",
      "base64",
    ),
  });
  await p.locator(".attachment img").waitFor();
  await open("甲");
  assert.equal(await p.locator(".attachment img").count(), 0);
  await click("本机环境");
  await click("检查应用更新");
  assert(await p.locator(".app-update button.save").isDisabled());
};
