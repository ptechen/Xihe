// OpenClaw tool adapter. Runs only for plugins explicitly trusted by the user.
// The desktop host launches this process inside its OS sandbox. No provider credentials are passed.
import { registerHooks } from "node:module";
import { pathToFileURL } from "node:url";
import { existsSync } from "node:fs";
import { join } from "node:path";
const input = [];
for await (const chunk of process.stdin) input.push(chunk);
const request = JSON.parse(Buffer.concat(input).toString());
const { id, entries, config, sdk, agent } = request;
const output = process.stdout.write.bind(process.stdout);
console.log = console.info = console.warn = () => {};
if (existsSync(join(sdk, "package.json"))) {
  const parentURL = pathToFileURL(join(sdk, "package.json")).href;
  registerHooks({
    resolve(name, context, next) {
      if (
        name.startsWith("openclaw/plugin-sdk") ||
        name.startsWith("@openclaw/plugin-sdk") ||
        name === "typebox" ||
        name === "@sinclair/typebox"
      ) {
        return next(
          name.replace("@openclaw/plugin-sdk", "openclaw/plugin-sdk"),
          { ...context, parentURL },
        );
      }
      return next(name, context);
    },
  });
}
const tools = new Map();
const ctx = {
  agentId: agent,
  workspaceDir: process.cwd(),
  pluginConfig: config,
};
const api = {
  id,
  name: id,
  pluginConfig: config,
  config: { plugins: { entries: { [id]: { enabled: true, config } } } },
  logger: { debug() {}, info() {}, warn() {}, error() {} },
  registerTool(value) {
    const instance = typeof value === "function" ? value(ctx) : value;
    for (const tool of [instance].flat()) {
      if (!tool) continue;
      if (
        typeof tool.execute !== "function" ||
        !/^[a-zA-Z0-9_-]{1,64}$/.test(tool.name) ||
        tools.has(tool.name)
      )
        throw Error("invalid tool");
      tools.set(tool.name, tool);
    }
  },
};
try {
  for (const file of entries) {
    const module = await import(pathToFileURL(file).href);
    const plugin = module.default ?? module;
    if (typeof plugin === "function") await plugin(api);
    else if (typeof plugin.register === "function") await plugin.register(api);
    else if (typeof plugin.activate === "function") await plugin.activate(api);
    else throw Error("missing entry");
  }
  let data;
  if (request.call) {
    const call = request.call;
    const result = await tools
      .get(call.name)
      .execute(call.id, call.arguments, AbortSignal.timeout(25000));
    data =
      result?.content
        ?.map?.((block) => block.text)
        .filter(Boolean)
        .join("\n") ||
      result?.details ||
      result;
    if (result?.isError || result?.error) data = { error: result.error || data };
  } else {
    data = Array.from(tools.values(), ({ name, description, parameters }) => ({
      name,
      description: description || name,
      parameters: parameters || { type: "object", properties: {} },
    }));
  }
  output(JSON.stringify({ data: data ?? null }));
} catch (error) {
  // Never expose the command, operands, or plugin-supplied error text.
  let message = "插件初始化或调用失败，请检查 SDK 兼容性和配置";
  if (error?.code === "ERR_MODULE_NOT_FOUND") {
    message = "插件依赖未安装";
  } else if (
    (error?.code === "EPERM" && error.syscall === "spawn") ||
    // SDK wrappers may discard the code and syscall fields.
    error?.message === "spawn EPERM"
  ) {
    message = "插件无法启动子进程，请使用进程内操作";
  }
  output(JSON.stringify({ error: message }));
}
