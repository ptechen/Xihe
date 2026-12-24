export default {
  id: "xihe-clock",
  register(api) {
    api.registerTool({
      name: "world_clock",
      description: "查询某一时区当前的日期和时间",
      parameters: {
        type: "object",
        properties: {
          zone: { type: "string", description: "IANA 时区，如 Asia/Shanghai" },
        },
      },
      async execute(_id, args) {
        const fmt = new Intl.DateTimeFormat("zh-CN", {
          timeZone: args.zone || undefined,
          dateStyle: "full",
          timeStyle: "long",
        });
        return { content: [{ type: "text", text: fmt.format(new Date()) }] };
      },
    });
  },
};
