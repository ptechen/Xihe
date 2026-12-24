"use strict";
const $ = (id) => document.getElementById(id);
const esc = (value) =>
  String(value ?? "").replace(
    /[&<>"']/g,
    (c) =>
      ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[
        c
      ],
  );
const icons = {
  sidebar: "M5 3.5h14q2 0 2 2v13q0 2-2 2H5q-2 0-2-2v-13q0-2 2-2ZM9 4v16",
  panel: "M5 3.5h14q2 0 2 2v13q0 2-2 2H5q-2 0-2-2v-13q0-2 2-2ZM15 4v16",
  compose:
    "M11 4H6a3 3 0 0 0-3 3v11a3 3 0 0 0 3 3h11a3 3 0 0 0 3-3v-5M17 3a2.8 2.8 0 0 1 4 4l-9 9-5 1 1-5Z",
  search: "M17 17l4.5 4.5M19 11a8 8 0 1 1-16 0 8 8 0 1 1 16 0",
  agents:
    "M15 20v-2a4 4 0 0 0-4-4H7a4 4 0 0 0-4 4v2M13 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M17 4q5 3 0 7M18 14q4 1 3 6",
  layers: "m12 2 10 5-10 5L2 7Zm-10 10 10 5 10-5M2 17l10 5 10-5",
  chart: "M4 20V10M12 20V4M20 20v-7",
  monitor: "M4 3h16q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V5q0-2 2-2ZM12 17v4M7 21h10",
  gear: "m10 2-.6 2.5-2 1.2-2.5-.8-2.1 3.6L4.7 10v3L2.8 15l2.1 3.5 2.5-.6 2 1.3L10 22h4l.6-2.8 2-1.3 2.5.6 2.1-3.5-1.9-2v-3l1.9-1.5-2.1-3.6-2.5.8-2-1.2L14 2ZM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0",
  moon: "M20.8 14a9 9 0 0 1-10.9-11A9.2 9.2 0 1 0 20.8 14Z",
  sun: "M16 12a4 4 0 1 1-8 0 4 4 0 1 1 8 0M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5",
  bulb: "M9 18h6c0-4 4-4 4-9a7 7 0 0 0-14 0c0 5 4 5 4 9ZM10 21h4",
  pen: "m4 20 3-12 12-5 2 2-5 12-12 3Zm0 0 6-6m-1-2a2 2 0 1 0 4 0 2 2 0 1 0-4 0M14 5l5 5",
  code: "m7 6-6 6 6 6m10-12 6 6-6 6M14 4l-4 16",
  compare: "M4 4h6v16H4zM14 4h6v16h-6zM5 11h4m6 4h4",
  branch: "M3 12h4c6 0 3-7 9-7h5m-4-3 4 3-4 3M7 12c6 0 3 7 9 7h5m-4-3 4 3-4 3",
  clip: "M21 11 11 21a6 6 0 0 1-8-8L13 3a4 4 0 0 1 6 6L9 19a2 2 0 0 1-3-3l9-9",
  up: "M12 20V4m-7 7 7-7 7 7",
  down: "m6 9 6 6 6-6",
  more: "M4 12h.5m7 0h.5m7 0h.5",
  x: "M6 6l12 12M6 18 18 6",
  copy: "M10 8h9q2 0 2 2v9q0 2-2 2h-9q-2 0-2-2v-9q0-2 2-2Zm5-4V3H4Q3 3 3 4v11h1",
  plus: "M12 4v16M4 12h16",
  check: "m4 13 5 5L20 6",
  stop: "M6 6h12v12H6Z",
  pin: "M9 4h6l1 8 3 3H5l3-3zM12 15v6",
  trash: "M3 6h18M5 6l1 15h12l1-15M9 6V3h6v3M10 10v7m4-7v7",
  bot: "M5 6h14q2 0 2 2v10q0 2-2 2H5q-2 0-2-2V8q0-2 2-2ZM12 6V2M9 11v3m6-3v3",
  book: "M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1Zm0 0v14",
  chat: "M5 4h14q2 0 2 2v10q0 2-2 2H9l-6 4V6q0-2 2-2Z",
  export: "M3 15v5h18v-5M12 3v13M7 11l5 5 5-5",
  edit: "m3 21 5-1L21 7l-4-4L4 16zm11-15 4 4",
  refresh:
    "M21 4v6h-6M3 20v-6h6M4 9a8 8 0 0 1 15-2l2 3M3 14l2 3a8 8 0 0 0 15-2",
};
function icon(name, size = 18) {
  return `<svg aria-hidden="true" width="${size}" height="${size}" viewBox="0 0 24 24" fill="${name === "stop" ? "currentColor" : "none"}" stroke="currentColor" stroke-width="${name === "more" ? 3 : name === "up" ? 2.2 : 1.75}" stroke-linecap="round" stroke-linejoin="round"><path d="${icons[name]}"/></svg>`;
}
function mark() {
  const petals = Array.from(
    { length: 14 },
    (_, i) =>
      `<path transform="rotate(${(i * 360) / 14} 50 50)" d="M48 33C45 24 53 6 69 4Q77 4 80 11C64 11 54 21 52 33Z" fill="hsl(${234 + Math.sin(i * 0.45) * 22} 88% ${61 + Math.cos(i * 0.45) * 8}%)"/>`,
  );
  return `<svg aria-hidden="true" viewBox="-3 -3 106 106">${petals.join("")}</svg>`;
}
function avatar(a) {
  return `<span class="avatar c${a.color}">${a.color === 0 ? mark() : icon(["", "code", "book", "bulb", "bot", "pen"][a.color], 17)}</span>`;
}
function landscape() {
  const curves = Array.from({ length: 54 }, (_, i) => {
    const t = i / 53;
    return `<path d="M-20 ${36 + 165 * t} C 200 ${31 + 320 * t} 296 ${312 - 122 * t} 553 ${228 - 34 * t} S 964 ${10 + 354 * t} 1230 ${93 - 63 * t}" opacity="${0.4 - 0.22 * t}"/>`;
  });
  $("landscape").innerHTML =
    `<svg viewBox="0 0 1200 300" preserveAspectRatio="none"><defs>
 <linearGradient id="wave"><stop stop-color="#83abff"/><stop offset=".42" stop-color="#869dff" stop-opacity=".42"/><stop offset=".74" stop-color="#9f90fe"/><stop offset="1" stop-color="#af8dff"/></linearGradient>
 <linearGradient id="mist" x2="0" y2="1"><stop stop-color="#9bb6ff" stop-opacity=".12"/><stop offset="1" stop-color="#b0b3ff" stop-opacity=".01"/></linearGradient></defs>
 <path fill="url(#mist)" d="M0 36C200 31 296 312 553 228S964 10 1230 93V300H0Z"/>
 <g fill="none" stroke="url(#wave)" stroke-width=".94">${curves.join("")}</g></svg>`;
}
for (const el of document.querySelectorAll("[data-icon]")) {
  el.innerHTML = icon(
    el.dataset.icon,
    el.id === "send" ? 21 : el.closest("#ideas") ? 16 : 18,
  );
  if (el.ariaLabel) el.title = el.ariaLabel;
}
for (const el of document.querySelectorAll(".mark")) el.innerHTML = mark();
landscape();
const hash = location.hash.slice(1);
if (hash) {
  sessionStorage.setItem("key", hash);
  history.replaceState(null, "", location.pathname);
}
const token = sessionStorage.getItem("key");
const favicon = document.createElement("link");
favicon.rel = "icon";
favicon.href =
  "data:image/svg+xml," +
  encodeURIComponent(
    mark().replace("<svg ", '<svg xmlns="http://www.w3.org/2000/svg" '),
  );
document.head.appendChild(favicon);
if (!navigator.platform.includes("Mac")) {
  document.querySelector(".new kbd").textContent = "Ctrl J";
  document.querySelector("[data-do=search] kbd").textContent = "Ctrl K";
}
let data = { rooms: [], agents: [], models: [], turns: [], unlocked: [] };
let room = sessionStorage.getItem("room") || "",
  agents = [],
  overrides = {},
  file = null,
  sending = false;
let serial = 0,
  timer,
  notice,
  lastContent = "",
  lastRoom = "",
  lastList = "",
  connected = false;
const dialog = $("dialog"),
  popup = $("popover"),
  input = $("text"),
  feed = $("feed");
const current = () => data.rooms.find((r) => r.id === room);
const agent = (k) => data.agents.find((a) => a.id === k);
const model = (k) => data.models.find((m) => m.id === k);
const chosen = (k) => model(overrides[k]) || model(agent(k)?.model);
const routeLabel = (m) => (m ? m.name : "连接模型");
const locked = (m) => m.needs_key && !data.unlocked.includes(m.id);
const date = (t) =>
  new Date(t).toLocaleString("zh-CN", {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
const fmt = (n) => n.toLocaleString("zh-CN");
const cut = (s) => `<span class="cut">${esc(s)}</span>`;
const row = (name, detail) =>
  `<span class="rowtext"><strong>${esc(name)}</strong>${detail ? `<small>${esc(detail)}</small>` : ""}</span>`;
const button = (action, label, key = "", cls = "choice") =>
  `<button type="button" class="${cls}" data-do="${action}" data-id="${esc(key)}">${label}</button>`;
function tool(action, key, label, image) {
  return `<button type="button" class="icon" title="${label}" aria-label="${label}" data-do="${action}" data-id="${esc(key)}">${icon(image, 16)}</button>`;
}
function setTheme(dark) {
  document.documentElement.classList.toggle("dark", dark);
  $("theme").innerHTML = icon(dark ? "sun" : "moon");
}
setTheme(matchMedia("(prefers-color-scheme:dark)").matches);
function toast(s) {
  if (dialog.open) {
    $("problem").textContent = s;
    return;
  }
  $("toast").textContent = s;
  $("toast").hidden = false;
  clearTimeout(notice);
  notice = setTimeout(() => ($("toast").hidden = true), 3600);
}
async function request(path, body) {
  const response = await fetch("/api/" + path, {
    method: body ? "POST" : "GET",
    headers: {
      Authorization: "Bearer " + token,
      "Content-Type": "application/json",
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (response.status === 401)
    throw Error("连接已失效，请从 Xihe 重新打开工作台");
  const value = await response.json().catch(() => ({}));
  if (!response.ok) throw Error(value.error || "请求失败，请检查输入");
  return value;
}
const act = (action, body) => request("action", { action, ...body });
function online(ok) {
  connected = ok;
  $("health").classList.toggle("online", ok);
  $("health").querySelector("span").textContent = ok
    ? data.active
      ? data.active + " 个回复生成中"
      : "服务在线"
    : "重新连接中";
}
async function refresh() {
  const ticket = ++serial;
  clearTimeout(timer);
  try {
    const next = await request("state?room=" + encodeURIComponent(room));
    if (ticket !== serial) return;
    data = next;
    if (data.dark !== null) setTheme(data.dark);
    if (room && !current()) {
      room = "";
      sessionStorage.removeItem("room");
    }
    agents = agents.filter(agent);
    if (!agents.length && data.turns.length) {
      const prior = data.turns
        .at(-1)
        .replies.filter((r) => agent(r.agent) && model(r.model));
      agents = prior.map((r) => r.agent);
      overrides = Object.fromEntries(prior.map((r) => [r.agent, r.model]));
    }
    if (!agents.length) agents = [data.agents[0].id];
    online(true);
    render();
  } catch (e) {
    if (ticket === serial) {
      if (connected || !data.agents.length) toast(e.message);
      online(false);
    }
  } finally {
    if (ticket === serial)
      timer = setTimeout(refresh, data.active ? 250 : 2500);
  }
}
function prose(value) {
  // Escape first, then format a deliberately small text-only Markdown subset.
  return esc(value)
    .split("\x60\x60\x60")
    .map((block, i) =>
      i % 2
        ? `<pre><code>${block.replace(/^[\w#+.-]*\n/, "")}</code></pre>`
        : block
            .replace(/^\#{1,4} (.+)$/gm, "<strong>$1</strong>")
            .replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>")
            .replace(/\x60([^\x60\n]+)\x60/g, "<code>$1</code>"),
    )
    .join("");
}
function answer(r, i, j) {
  const running = r.status === "running";
  return `<article class="answer"><div class="line">${avatar(r)}<strong>${cut(r.name)}</strong><small class="cut">${esc(r.label)}</small>${running ? tool("stop", r.id, "停止这条回复", "stop") : ""}</div>
 <div class="prose">${prose(r.text)}${running ? '<span class="wait"></span>' : ""}</div>
 ${r.error ? `<p class="error">${esc(r.error)}</p>` : ""}
 <div class="actions">${r.text ? tool("copy", i + "-" + j, "复制回复", "copy") : ""}${!running ? tool("retry", i + "-" + j, "用这个智能体重新生成", "refresh") : ""}<span title="${r.usage ? `输入 ${fmt(r.usage.prompt_tokens)} · 输出 ${fmt(r.usage.completion_tokens)}` : ""}">${r.status === "stopped" ? "已停止 · " : ""}${(r.elapsed / 1000).toFixed(1)} 秒${r.tokens ? " · " + fmt(r.tokens) + " tokens" : ""}</span></div></article>`;
}
function render() {
  const list = JSON.stringify(data.rooms);
  if (lastList !== list) {
    $("rooms").innerHTML =
      data.rooms
        .map(
          (r) =>
            `<div class="room" data-room="${r.id}">${button("room", (r.active ? '<b class="dot"></b>' : r.pinned ? icon("pin", 14) : "") + cut(r.title), r.id, "")}${tool("roomMenu", r.id, "会话选项", "more")}</div>`,
        )
        .join("") || '<div class="empty-note">暂无会话</div>';
    lastList = list;
  }
  for (const el of $("rooms").children)
    el.classList.toggle("active", el.dataset.room === room);
  $("main").classList.toggle("empty", !room);
  document.title = (current()?.title || "羲和") + " · Xihe";
  const a = agent(agents[0]);
  $("current").innerHTML =
    avatar(a) +
    cut(agents.length > 1 ? agents.length + " 个智能体" : a.name) +
    icon("down", 14);
  $("model").innerHTML =
    icon("layers", 16) +
    cut(agents.length > 1 ? "模型分配" : routeLabel(chosen(a.id))) +
    icon("down", 14);
  $("multi").classList.toggle("on", agents.length > 1);
  $("team").innerHTML =
    agents.length > 1
      ? agents
          .map((k) =>
            button(
              "assign",
              avatar(agent(k)) +
                cut(agent(k).name + " · " + routeLabel(chosen(k))) +
                icon("down", 12),
              k,
              "tag",
            ),
          )
          .join("")
      : "";
  $("attachment").innerHTML = file
    ? button(
        "detach",
        icon("clip", 14) + cut(file.name) + icon("x", 14),
        "",
        "tag",
      )
    : "";
  const content = JSON.stringify(data.turns);
  if (content !== lastContent || room !== lastRoom) {
    const bottom =
      room !== lastRoom ||
      feed.scrollHeight - feed.scrollTop - feed.clientHeight < 90;
    $("messages").innerHTML = data.turns
      .map(
        (t, i) =>
          `<div class="ask">${esc(t.text)}</div><div class="replies ${t.replies.length > 1 ? "multiple" : ""}">${t.replies.map((r, j) => answer(r, i, j)).join("")}</div>`,
      )
      .join("");
    if (bottom) feed.scrollTop = feed.scrollHeight;
    lastContent = content;
    lastRoom = room;
  }
  updateInput();
  renderPanel();
}
function renderPanel() {
  if (!document.body.classList.contains("inspecting")) return;
  const r = current();
  $("details").innerHTML =
    `<div class="dlghead"><h2>会话详情</h2>${tool("panel", "", "关闭详情", "x")}</div>
 <p>${esc(r?.title || "新建对话")}</p>
 <h3>当前智能体</h3>${agents.map((k) => `<div class="line">${avatar(agent(k))}${row(agent(k).name, routeLabel(chosen(k)))}${tool("editAgent", k, "编辑智能体", "edit")}</div>`).join("")}
 <h3>对话用量</h3>
 <div class="line">轮次<span class="end">${r?.turns || 0}</span></div>
 <div class="line">已报告 tokens<span class="end">${fmt(r?.tokens || 0)}</span></div>
 <h3>最近回复</h3>${
   data.turns
     .flatMap((t) => t.replies)
     .slice(-8)
     .reverse()
     .map(
       (v) =>
         `<div class="line">${row(v.name, v.label)}<small>${{ done: "完成", stopped: "停止", running: "生成中", failed: "出错" }[v.status]} · ${(v.elapsed / 1000).toFixed(1)}s</small></div>`,
     )
     .join("") || "<small>还没有回复</small>"
 }
 ${r ? button("export", icon("export", 16) + "导出对话", "", "outline") : ""}`;
}
function updateInput() {
  const busy = !!current()?.active;
  $("send").disabled =
    sending || !connected || (!busy && !input.value.trim() && !file);
  $("send").classList.toggle("stop", busy);
  $("send").innerHTML = icon(busy ? "stop" : "up", busy ? 18 : 21);
  $("send").setAttribute("aria-label", busy ? "停止生成" : "发送");
  $("send").title = busy ? "停止生成" : "发送";
}
function grow() {
  input.style.height = "auto";
  if (input.value) input.style.height = input.scrollHeight + "px";
  updateInput();
}
const drafts = new Map();
async function openRoom(id = "", fresh = false) {
  if (sending) return;
  if (fresh || id !== room) {
    if (input.value || file) drafts.set(room, { text: input.value, file });
    else drafts.delete(room);
    room = id;
    sessionStorage.setItem("room", id);
    agents = [];
    overrides = {};
    input.value = drafts.get(id)?.text || "";
    file = drafts.get(id)?.file || null;
    if (fresh && !id) {
      input.value = "";
      file = null;
      drafts.delete("");
    }
  }
  dialog.close();
  closeSide();
  await refresh();
  grow();
  input.focus();
}
async function send(retry) {
  if (sending || !connected) return;
  if (current()?.active) {
    await Promise.allSettled(
      data.turns
        .at(-1)
        .replies.filter((r) => r.status === "running")
        .map((r) => act("stop", { id: r.id })),
    );
    await refresh();
    return;
  }
  const text =
    retry?.text ||
    [input.value.trim(), file ? "【" + file.name + "】\n" + file.text : ""]
      .filter(Boolean)
      .join("\n\n");
  if (!text) return;
  const routes =
    retry?.routes ||
    agents.map((k) => ({ agent: k, model: chosen(k)?.id || "" }));
  if (routes.some((r) => !model(r.model))) return editModel();
  const missing = routes.find((r) => locked(model(r.model)));
  if (missing) return editModel(missing.model);
  sending = true;
  updateInput();
  try {
    const result = await act("send", { room, text, routes });
    if (!retry) {
      input.value = "";
      file = null;
      drafts.delete(room);
    }
    room = result.id;
    sessionStorage.setItem("room", room);
    lastRoom = "";
    await refresh();
    grow();
    feed.scrollTop = feed.scrollHeight;
  } finally {
    sending = false;
    updateInput();
  }
}

function closeSide() {
  document.body.classList.remove("mobileNav");
  if (innerWidth <= 1080) document.body.classList.remove("inspecting");
}
function modal(title, content, submit) {
  closeSide();
  popup.hidden = true;
  dialog.innerHTML = `<div class="dlghead"><h2 id="title">${esc(title)}</h2>${tool("close", "", "关闭", "x")}</div>${content}<div id="problem" role="alert" class="error"></div>`;
  if (!dialog.open) dialog.showModal();
  const form = dialog.querySelector("form");
  if (form && submit)
    form.onsubmit = async (e) => {
      e.preventDefault();
      const btn = form.querySelector("[type=submit]");
      if (btn.disabled) return;
      btn.disabled = true;
      try {
        await submit(new FormData(form));
      } catch (err) {
        toast(err.message);
      } finally {
        btn.disabled = false;
      }
    };
  dialog.querySelector("[autofocus]")?.focus();
}
function menu(anchor, html) {
  popup.innerHTML = html;
  const rect = anchor.getBoundingClientRect();
  const gap = 6;
  const above = rect.top - gap - 10;
  const below = innerHeight - rect.bottom - gap - 10;
  popup.style.setProperty("--available-height", Math.max(above, below) + "px");
  popup.hidden = false;
  popup.scrollTop = 0;
  const b = popup.getBoundingClientRect();
  popup.style.left =
    Math.max(12, Math.min(innerWidth - b.width - 12, rect.left)) + "px";
  popup.style.top =
    (below < b.height && above > below
      ? rect.top - b.height - gap
      : rect.bottom + gap) + "px";
}
const check = (flag) => (flag ? icon("check", 15) : "");
function pick(anchor) {
  menu(
    anchor,
    data.agents
      .map((a) =>
        button(
          "choose",
          avatar(a) +
            row(a.name, routeLabel(chosen(a.id))) +
            check(agents.includes(a.id)),
          a.id,
        ),
      )
      .join("") +
      "<hr>" +
      button("multi", icon("agents") + "并行对话") +
      button("addAgent", icon("plus") + "新建智能体"),
  );
}
function assign(anchor, key) {
  if (!data.models.length) return editModel();
  menu(
    anchor,
    `<div class="tagline">${esc(agent(key).name)} · 仅本次会话</div>` +
      data.models
        .map((m) =>
          button(
            "override",
            row(m.name, modelService(m)) + check(chosen(key)?.id === m.id),
            key + "-" + m.id,
          ),
        )
        .join("") +
      "<hr>" +
      button("addModel", icon("plus") + "添加模型"),
  );
}
const footer = (label, front = "") =>
  `<div class="line">${front}<div class="spacer"></div><button class="primary" type="submit">${label}</button></div>`;
function assignTeam() {
  if (!data.models.length) return editModel();
  modal(
    "分配会话模型",
    `<form>${agents.map((k) => `<label>${esc(agent(k).name)}<select name="${k}">${data.models.map((m) => `<option value="${m.id}" ${m.id === chosen(k)?.id ? "selected" : ""}>${esc(m.name + " · " + modelService(m))}</option>`).join("")}</select></label>`).join("")}
 <small>只应用于当前会话。更换模型后，之前的消息不会发送给新模型。</small>${footer("应用", button("addModel", "添加模型", "", "outline"))}</form>`,
    (f) => {
      overrides = { ...overrides, ...Object.fromEntries(f) };
      dialog.close();
      render();
      input.focus();
    },
  );
}
function multi() {
  modal(
    "并行对话",
    `<form><p class="muted">同一条消息会分别发给选中的智能体。每个智能体只会看到自己在当前模型上的对话，最多选择 6 个。</p>
 <div class="list stack">${data.agents.map((a) => `<label class="choice line"><input type="checkbox" name="member" value="${a.id}" ${agents.includes(a.id) ? "checked" : ""}>${avatar(a)}${row(a.name, routeLabel(chosen(a.id)))}</label>`).join("")}</div>
 ${footer("确定", button("addAgent", icon("plus", 15) + "新建智能体", "", "outline"))}</form>`,
    (f) => {
      const members = f.getAll("member");
      if (!members.length || members.length > 6)
        return toast("请选 1 至 6 个智能体");
      agents = members;
      dialog.close();
      render();
      input.focus();
    },
  );
}
function manageAgents() {
  modal(
    "智能体",
    `<div class="list stack">${data.agents.map((a) => `<div class="line">${button("choose", avatar(a) + row(a.name, routeLabel(model(a.model))), a.id, "choice")}${tool("editAgent", a.id, "编辑 " + esc(a.name), "edit")}</div>`).join("")}</div><hr>${button("addAgent", icon("plus", 16) + "新建智能体", "", "choice")}`,
  );
}
function editAgent(key = "") {
  const a = agent(key) || {
    name: "",
    prompt: "",
    color: 3,
    model: data.models[0]?.id,
  };
  modal(
    key ? "编辑智能体" : "新建智能体",
    `<form>
 <div class="radios group">${[0, 1, 2, 3, 4, 5].map((color) => `<label> <input type="radio" name="color" aria-label="头像 ${color + 1}" value="${color}" ${color === a.color ? "checked" : ""}>${avatar({ color })}</label>`).join("")}</div>
 <label>名称<input name="name" required maxlength="26" placeholder="例如，产品设计师" value="${esc(a.name)}" autofocus></label>
 <label>默认模型<select name="model">${data.models.map((m) => `<option value="${m.id}" ${m.id === a.model ? "selected" : ""}>${esc(m.name + " · " + modelService(m))}</option>`).join("") || '<option value="">尚未连接模型</option>'}</select></label>
 <label>角色指令<textarea name="prompt" placeholder="描述这个智能体的职责和回答方式…" required maxlength="8192">${esc(a.prompt)}</textarea></label>
 ${footer("保存智能体", key ? button("deleteAgent", "删除智能体", key, "danger") : "")}</form>`,
    async (f) => {
      const result = await act("agent", {
        agent: {
          ...Object.fromEntries(f),
          id: key,
          color: Number(f.get("color")),
        },
      });
      delete overrides[result.id];
      if (!key) agents = [result.id];
      dialog.close();
      await refresh();
      toast("已保存智能体");
    },
  );
}
const nativeMessages = (m) => m.protocol === "anthropic";
const protocolName = (m) => (nativeMessages(m) ? "Anthropic" : "OpenAI");
const modelService = (m) => protocolName(m) + " · " + new URL(m.base).host;

function manageModels() {
  modal(
    "模型服务",
    `<div class="list stack">${data.models.map((m) => button("editModel", icon("layers") + row(m.name, (locked(m) ? "请重新输入凭据 · " : "") + modelService(m)) + icon("edit", 16), m.id)).join("") || "<p>连接 OpenAI 兼容服务或 Anthropic Messages 模型。</p>"}</div><hr>${button("addModel", icon("plus", 16) + "添加模型", "", "choice")}<p class="muted">密钥与令牌仅保存在服务内存，重启后需要重新输入。</p>`,
  );
}
function editModel(key = "") {
  const defaults = {
    openai: "http://127.0.0.1:8000/v1",
    anthropic: "https://api.anthropic.com/v1",
  };
  const m = model(key) || {
    base: defaults.openai,
    name: "",
    stream: true,
    protocol: "openai",
  };
  const fixed = key ? "disabled" : "";
  modal(
    key ? "模型设置" : "添加模型",
    `<form autocomplete="off" id="providerForm">
 <label>接口协议<select id="protocol" name="protocol" ${fixed}>
   <option value="openai">OpenAI · Chat Completions</option>
   <option value="anthropic" ${nativeMessages(m) ? "selected" : ""}>Anthropic · Messages</option>
 </select></label>
 <label>服务地址<div class="line"><input name="base" id="base" required type="url" value="${esc(m.base)}" ${key ? "readonly" : ""}>${key ? "" : button("discover", "获取模型", "", "outline")}</div></label>
 <label>模型 ID<input name="name" id="modelID" required placeholder="填写服务使用的模型名称" value="${esc(m.name)}" ${key ? "readonly" : ""}></label>
 <div hidden id="found"></div>
 <div id="nativeOptions" hidden>
 <label>认证方式<select id="auth" name="auth" ${fixed}><option value="key">x-api-key</option><option value="bearer" ${m.bearer ? "selected" : ""}>Bearer Token</option></select></label>
 <label>最大输出 tokens<input type="number" required min="1" max="4294967295" id="maxTokens" name="max_tokens" value="${m.max_tokens || 4096}"></label>
 </div>
 <label><span id="credentialLabel">API 密钥</span><input id="credential" name="secret" type="password" autocomplete="new-password" placeholder="${key && locked(m) ? "请重新输入凭据" : m.needs_key ? "留空沿用当前凭据" : "仅本次服务有效"}"></label>
 ${m.needs_key ? '<label class="line"><input type="checkbox" name="clear">移除当前凭据</label>' : ""}
 <div class="group"><label class="line"><input type="checkbox" name="stream" ${m.stream ? "checked" : ""}>流式输出</label>
 <label class="line" id="cacheOption" hidden><input type="checkbox" name="cache" ${m.cache ? "checked" : ""}>提示词缓存</label></div>
 <small id="providerHint"></small>
 ${footer("保存模型", key ? button("deleteModel", "删除模型", key, "danger") : "")}</form>`,
    async (f) => {
      const protocol = $("protocol").value;
      const native = protocol === "anthropic";
      await act("model", {
        id: key,
        base: f.get("base"),
        name: f.get("name"),
        stream: f.has("stream"),
        protocol,
        bearer: native && $("auth").value === "bearer",
        cache: native && f.has("cache"),
        max_tokens: native ? Number(f.get("max_tokens")) : null,
        secret: f.has("clear") ? "" : f.get("secret") || null,
      });
      dialog.close();
      await refresh();
      toast("模型已保存");
    },
  );
  const update = () => {
    const native = $("protocol").value === "anthropic";
    $("nativeOptions").hidden = $("cacheOption").hidden = !native;
    $("maxTokens").disabled = !native;
    $("credentialLabel").textContent =
      native && $("auth").value === "bearer" ? "Bearer 令牌" : "API 密钥";
    $("providerHint").textContent = native
      ? "使用 /v1/messages。获取模型会将凭据发送到上方地址。开启缓存可能产生额外写入费用。"
      : "使用 /chat/completions。获取模型仅查询本机端口，远程服务请填写模型 ID。";
    $("modelID").placeholder = native
      ? "填写 Claude 或兼容服务的模型 ID"
      : "填写服务使用的模型名称";
    if (!key) {
      $("credential").value = "";
      if ($("base").value === "")
        $("base").value = defaults[$("protocol").value];
    }
  };
  $("protocol").onchange = () => {
    if (Object.values(defaults).includes($("base").value))
      $("base").value = defaults[$("protocol").value];
    $("modelID").value = "";
    $("found").hidden = true;
    update();
  };
  $("auth").onchange = () => {
    $("found").hidden = true;
    update();
  };
  $("base").oninput = () => {
    $("credential").value = "";
    $("found").hidden = true;
  };
  update();
}
async function discover() {
  const base = new URL($("base").value);
  const protocol = $("protocol").value;
  if (
    protocol !== "anthropic" &&
    (!["127.0.0.1", "localhost"].includes(base.hostname) ||
      base.protocol !== "http:" ||
      !base.port ||
      base.pathname.replace(/\/$/, "") !== "/v1")
  )
    return toast("获取模型请使用 http://127.0.0.1:端口/v1");
  const target = $("found");
  toast("正在连接…");
  const result =
    protocol === "anthropic"
      ? await act("anthropic_models", {
          base: base.href,
          secret: $("credential").value || null,
          bearer: $("auth").value === "bearer",
        })
      : await act("discover", { port: Number(base.port) });
  if (
    !target.isConnected ||
    $("protocol").value !== protocol ||
    new URL($("base").value).href !== base.href
  )
    return;
  target.hidden = false;
  target.innerHTML = `<select id="detected" aria-label="可用模型">${result.names.map((s) => `<option>${esc(s)}</option>`).join("")}</select>`;
  $("modelID").value = result.names[0];
  $("detected").onchange = (e) => ($("modelID").value = e.target.value);
  toast("");
}
function search() {
  modal(
    "搜索会话",
    '<input autofocus type="search" id="query" placeholder="输入会话标题…" aria-label="搜索会话"><div class="list stack" id="matches"></div>',
  );
  const find = () => {
    $("matches").innerHTML =
      data.rooms
        .filter((r) =>
          r.title.toLowerCase().includes($("query").value.toLowerCase()),
        )
        .map((r) =>
          button("room", icon("chat") + row(r.title, date(r.updated)), r.id),
        )
        .join("") || '<p class="muted">没有匹配的会话</p>';
  };
  $("query").oninput = find;
  find();
}
function usage() {
  const sum = (k) => data.rooms.reduce((n, r) => n + r[k], 0);
  const peak = Math.max(1, ...data.rooms.map((r) => r.tokens));
  modal(
    "用量统计",
    `<p>${data.rooms.length} 个会话，${sum("turns")} 轮对话，正在生成 ${data.active} 条回复</p>
 <h2>${fmt(sum("tokens"))} tokens</h2><p class="muted">统计模型服务返回的用量。Anthropic 输入包含未缓存、缓存写入和缓存读取的 tokens。</p><div class="stack">${[
   ...data.rooms,
 ]
   .sort((a, b) => b.tokens - a.tokens)
   .map(
     (r) =>
       button(
         "room",
         cut(r.title) + `<small class="end">${fmt(r.tokens)}</small>`,
         r.id,
       ) +
       `<div class="bar"><div style="width:${(r.tokens / peak) * 100}%"></div></div>`,
   )
   .join("")}</div>`,
  );
}
function settings() {
  modal(
    "工作空间设置",
    `<div class="list">
 ${button("theme", icon("moon") + row("切换主题", document.documentElement.classList.contains("dark") ? "深色" : "浅色"))}
 ${button("agents", icon("agents") + row("智能体", data.agents.length + " 个角色"))}
 ${button("models", icon("layers") + row("模型服务", data.models.length + " 个模型"))}
 <hr><p class="muted">对话保存在本机。按 Enter 发送，Shift + Enter 换行，⌘ / Ctrl + K 搜索会话，⌘ / Ctrl + J 新建对话。新会话会采用智能体的默认模型。</p></div>`,
  );
}
function confirmRemoval(kind, key) {
  const item =
    kind === "room"
      ? data.rooms.find((r) => r.id === key)
      : kind === "model"
        ? model(key)
        : agent(key);
  modal(
    "确认删除",
    `<form><p>删除「${esc(item.name || item.title)}」？${kind === "room" ? "此会话的所有消息将从本机移除。" : "已保存的对话内容不会随之删除。"}</p>${footer("确认删除", button("close", "取消", "", "outline"))}</form>`,
    async () => {
      if (kind === "room") {
        await act("room", { id: key, op: "delete" });
        drafts.delete(key);
        if (key === room) {
          input.value = "";
          file = null;
          await openRoom("", true);
        }
      } else {
        await act("remove", { id: key, model: kind === "model" });
      }
      dialog.close();
      await refresh();
    },
  );
}
function exportRoom() {
  const md = data.turns
    .map(
      (t) =>
        `## 我\n\n${t.text}\n\n` +
        t.replies
          .map((r) => `## ${r.name} · ${r.label}\n\n${r.text || r.error}`)
          .join("\n\n"),
    )
    .join("\n\n");
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([md], { type: "text/markdown" }));
  link.download = "Xihe-" + room.slice(0, 6) + ".md";
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 15000);
}
async function execute(cmd, key = "", anchor) {
  const [i, j] = key.split("-");
  popup.hidden = true;
  switch (cmd) {
    case "collapse":
      document.body.classList.toggle(
        innerWidth <= 820 ? "mobileNav" : "compact",
      );
      break;
    case "settings":
      settings();
      break;
    case "close":
      dialog.close();
      break;
    case "panel":
      document.body.classList.toggle("inspecting");
      renderPanel();
      break;
    case "theme": {
      const dark = !document.documentElement.classList.contains("dark");
      await act("theme", { dark });
      setTheme(dark);
      if (dialog.open) settings();
      break;
    }
    case "new":
      await openRoom("", !room);
      break;
    case "room":
      await openRoom(key);
      break;
    case "search":
      search();
      break;
    case "pick":
      pick(anchor);
      break;
    case "multi":
      multi();
      break;
    case "choose":
      agents = [key];
      dialog.close();
      render();
      input.focus();
      break;
    case "model":
      if (agents.length > 1) assignTeam();
      else assign(anchor, agents[0]);
      break;
    case "assign":
      assign(anchor, key);
      break;
    case "override":
      overrides[i] = j;
      render();
      input.focus();
      break;
    case "agents":
      manageAgents();
      break;
    case "models":
      manageModels();
      break;
    case "addModel":
      editModel();
      break;
    case "addAgent":
      editAgent();
      break;
    case "editModel":
      editModel(key);
      break;
    case "editAgent":
      editAgent(key);
      break;
    case "discover":
      await discover();
      break;
    case "usage":
      usage();
      break;
    case "send":
      await send();
      break;
    case "stop":
      await act("stop", { id: key });
      await refresh();
      break;
    case "copy":
      await navigator.clipboard.writeText(data.turns[i].replies[j].text);
      toast("已复制");
      break;
    case "retry": {
      if (current()?.active) return toast("请等待本轮回复结束");
      const t = data.turns[i],
        r = t.replies[j];
      if (!model(r.model) || !agent(r.agent))
        return toast("原智能体或模型已删除");
      await send({
        text: t.text,
        routes: [{ agent: r.agent, model: r.model }],
      });
      break;
    }
    case "snippets":
      snippets();
      break;
    case "editSnippet":
      editSnippet(key);
      break;
    case "import":
      $("import").click();
      break;
    case "forgetSnippet":
      modal(
        "删除这条指令？",
        "<form>" +
          footer("确认删除", button("close", "取消", "", "outline")) +
          "</form>",
        async () => {
          await act("forget_snippet", { id: key });
          await refresh();
          snippets();
        },
      );
      break;
    case "idea": {
      const snippet = allSnippets().find((s) => s.id === key);
      if (!snippet) return toast("指令已删除");
      dialog.close();
      if (input.value.startsWith("/") && !input.value.includes(" "))
        input.value = "";
      input.value += snippet.text + "\n\n";
      grow();
      input.focus();
      break;
    }
    case "roomMenu":
      menu(
        anchor,
        button("rename", icon("edit", 16) + "重命名", key) +
          button(
            "pin",
            icon("pin", 16) +
              (data.rooms.find((r) => r.id === key).pinned
                ? "取消置顶"
                : "置顶会话"),
            key,
          ) +
          button(
            "deleteRoom",
            icon("trash", 16) + "删除会话",
            key,
            "choice danger",
          ),
      );
      break;
    case "rename":
      modal(
        "重命名会话",
        `<form><input name="title" aria-label="会话标题" required autofocus maxlength="64" value="${esc(data.rooms.find((r) => r.id === key).title)}">${footer("保存")}</form>`,
        async (f) => {
          await act("room", { op: "rename", id: key, value: f.get("title") });
          dialog.close();
          await refresh();
        },
      );
      break;
    case "pin":
      await act("room", { op: "pin", id: key });
      await refresh();
      break;
    case "deleteRoom":
      confirmRemoval("room", key);
      break;
    case "deleteModel":
      confirmRemoval("model", key);
      break;
    case "deleteAgent":
      confirmRemoval("agent", key);
      break;
    case "file":
      $("file").click();
      break;
    case "detach":
      file = null;
      render();
      break;
    case "export":
      exportRoom();
      break;
  }
}
function run(...args) {
  execute(...args).catch((e) => toast(e.message));
}
window.xiheCommand = (cmd) => {
  dialog.close();
  run(cmd);
};
document.addEventListener("click", (e) => {
  const el = e.target.closest("[data-do]");
  if (el) run(el.dataset.do, el.dataset.id, el);
  else if (!popup.contains(e.target)) popup.hidden = true;
});
$("veil").onclick = closeSide;
$("file").onchange = async (e) => {
  const f = e.target.files[0];
  e.target.value = "";
  if (!f) return;
  if (f.size > 60000) return toast("请选择小于 60 KB 的文本文件");
  try {
    const text = new TextDecoder("utf-8", { fatal: true }).decode(
      await f.arrayBuffer(),
    );
    if (text.includes("\0")) throw Error();
    file = { name: f.name, text };
    render();
  } catch {
    toast("请使用 UTF-8 文本文件");
  }
};
const ideas = [
  ["头脑风暴", "帮我围绕下面的主题提出五个不同的创意，说明各自的亮点。"],
  ["写作润色", "帮我润色下面的文字，保留原意，让表达更自然。"],
  ["编写代码", "请给出实现以下功能的代码，并解释关键步骤。"],
  ["对比分析", "从成本、可行性和风险三个角度比较以下方案。"],
].map(([name, text], index) => ({
  id: String(index),
  name,
  text,
  builtin: true,
}));
const allSnippets = () => [...(data.snippets || []), ...ideas];
function snippets() {
  modal(
    "指令库",
    '<p class="muted">选择指令插入输入框，检查后再发送。也可以在对话中键入 / 快速查找。</p><div class="list stack">' +
      allSnippets()
        .map(
          (s) =>
            '<div class="line">' +
            button("idea", icon("book") + row(s.name, s.text), s.id) +
            (s.builtin ? "" : tool("editSnippet", s.id, "编辑指令", "edit")) +
            "</div>",
        )
        .join("") +
      "</div><hr>" +
      button("editSnippet", icon("plus", 16) + "新建指令"),
  );
}
function editSnippet(key) {
  const entry = data.snippets.find((s) => s.id === key);
  modal(
    key ? "编辑指令" : "新建指令",
    '<form><label>名称<input autofocus required name="name" maxlength="26" value="' +
      esc(entry?.name) +
      '"></label><label>指令内容<textarea name="text" required maxlength="8192">' +
      esc(entry?.text) +
      '</textarea></label><input type="file" hidden id="import" accept=".md,.txt"><small>仅导入 UTF-8 文本，最多 8 KB。不会加载脚本或关联文件。</small>' +
      button(
        "import",
        icon("clip", 16) + "导入 Markdown 或文本",
        "",
        "outline",
      ) +
      footer(
        "保存指令",
        entry ? button("forgetSnippet", "删除指令", key, "danger") : "",
      ) +
      "</form>",
    async (f) => {
      await act("snippet", {
        snippet: { id: key, name: f.get("name"), text: f.get("text") },
      });
      await refresh();
      snippets();
    },
  );
  $("import").onchange = async (event) => {
    const file = event.target.files[0];
    if (!file) return;
    const form = event.target.form;
    if (file.size > 8192) return toast("指令文件不能超过 8 KB");
    try {
      const text = new TextDecoder("utf-8", { fatal: true }).decode(
        await file.arrayBuffer(),
      );
      if (!form.elements.name.value)
        form.elements.name.value = file.name
          .replace(/\.[^.]+$/, "")
          .slice(0, 26);
      form.elements.text.value = text;
    } catch {
      toast("请选择 UTF-8 纯文本文件");
    }
  };
}
function slashMenu() {
  const match = input.value.match(/^\/([^\s/]*)$/);
  if (!match) {
    popup.hidden = true;
    return;
  }
  const list = allSnippets()
    .filter((s) => s.name.toLowerCase().includes(match[1].toLowerCase()))
    .slice(0, 6);
  if (!list.length) {
    popup.hidden = true;
    return;
  }
  menu(
    input,
    list
      .map((s) => button("idea", icon("book", 16) + row(s.name, s.text), s.id))
      .join(""),
  );
  popup.querySelector("button").classList.add("selected");
}
function navigateSnippets(e) {
  const active = popup.querySelector(".selected[data-do=idea]");
  if (popup.hidden || !active || e.target !== input || e.shiftKey) return false;
  if (e.key === "Enter" || e.key === "Tab") {
    e.preventDefault();
    active.click();
    return true;
  }
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    const next =
      e.key === "ArrowDown"
        ? active.nextElementSibling || popup.firstElementChild
        : active.previousElementSibling || popup.lastElementChild;
    active.classList.remove("selected");
    next.classList.add("selected");
    next.scrollIntoView({ block: "nearest" });
    return true;
  }
  return false;
}
input.oninput = () => {
  grow();
  slashMenu();
};
document.addEventListener("keydown", (e) => {
  if (e.isComposing || e.keyCode === 229 || navigateSnippets(e)) return;
  if (e.key === "Escape") {
    popup.hidden = true;
    closeSide();
  }
  if (dialog.open) return;
  if ((e.metaKey || e.ctrlKey) && !e.shiftKey) {
    const cmd = { k: "search", n: "new", j: "new", ",": "settings" }[
      e.key.toLowerCase()
    ];
    if (cmd) {
      e.preventDefault();
      run(cmd);
    }
  }
  if (e.target === input && e.key === "Enter" && !e.shiftKey) {
    e.preventDefault();
    if (!$("send").disabled && !current()?.active) run("send");
  }
});
addEventListener("resize", () => {
  popup.hidden = true;
  if (innerWidth > 820) document.body.classList.remove("mobileNav");
});
addEventListener("focus", refresh);
refresh();
