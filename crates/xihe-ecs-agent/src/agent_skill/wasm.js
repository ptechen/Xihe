'use strict';
// The module gets a single fixed page, no WASI and no callable imports.
const {modules, input} = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
let data = Buffer.from(input);
for (const bytes of modules) {
    const code = Uint8Array.from(bytes);
    const mod = new WebAssembly.Module(code);
    const imports = WebAssembly.Module.imports(mod);
    if (imports.length !== 1 || imports[0].module !== "env" ||
        imports[0].name !== "memory" || imports[0].kind !== "memory") process.exit(1);
    // Reject additional memories and tables before instantiation. The engine has
    // already validated section ordering, lengths and LEB128 encodings.
    for (let i = 8; i < code.length;) {
        const id = code[i++];
        if (id === 4 || id === 5) process.exit(1);
        let n = 0, shift = 0, b;
        do {
            b = code[i++];
            n += (b & 127) * 2 ** shift;
            shift += 7;
        } while (b & 128);
        i += n;
    }
    const memory = new WebAssembly.Memory({initial: 1, maximum: 1});
    const instance = new WebAssembly.Instance(mod, {env: {memory}});
    const view = new Uint8Array(memory.buffer);
    view.set(data);
    const n = instance.exports.run(data.length);
    if (!Number.isInteger(n) || n < 1 || n > 32768) process.exit(1);
    data = Buffer.from(new Uint8Array(memory.buffer, 0, n));
    JSON.parse(new TextDecoder("utf-8", {fatal:true}).decode(data));
}
process.stdout.write(data);
