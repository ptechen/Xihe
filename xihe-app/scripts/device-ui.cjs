// Drive a second isolated studio over the same test-only IPC as the main UI.
const { spawn } = require("node:child_process");
const { createInterface } = require("node:readline");
const assert = require("node:assert/strict");

module.exports = async function devices(binary, page, click, shot) {
  const peer = spawn(binary, ["tests::stdio", "--ignored", "--exact", "--nocapture"]);
  const lines = createInterface({ input: peer.stdout })[Symbol.asyncIterator]();
  async function request(action) {
    peer.stdin.write(JSON.stringify({ op: "devices", action }) + "\n");
    for (;;) {
      const { done, value } = await lines.next();
      assert(!done);
      if (!value.includes("XIHE ")) continue;
      const reply = JSON.parse(value.split("XIHE ")[1]);
      assert(!reply.Err, reply.Err);
      return reply.Ok;
    }
  }
  try {
    await page.getByRole("navigation").getByRole("button",{name:"设备互联",exact:true}).click();
    await page.locator(".devices-page h2").getByText("设备互联",{exact:true}).waitFor();
    assert.equal(await page.locator("nav .picked").innerText(),"设备互联");
    assert.equal(await page.locator(".section-tabs").count(),0);
    await page.getByText("开启互联",{exact:true}).waitFor();
    await shot("devices-menu");
    await page.evaluate(()=>{
      // Replace only the native camera bridge and OS identification in browser tests.
      const core=window.__TAURI__.core;
      const invoke=core.invoke;
      window.restoreScanner=()=>{ core.invoke=invoke; };
      core.invoke=async (cmd,args)=>{
        if(cmd==="plugin:barcode-scanner|request_permissions")return {camera:window.denyCamera?"denied":"granted"};
        if(cmd==="plugin:barcode-scanner|scan"){
          window.scanOptions=args;
          return new Promise((resolve,reject)=>{
            window.resolveCode=content=>resolve({content});
            window.rejectCode=reject;
          });
        }
        if(cmd==="plugin:barcode-scanner|cancel"){window.rejectCode("cancelled");return;}
        const val=await invoke(cmd,args);
        if(args.request?.op==="devices" && val?.identity) val.platform="ios";
        return val;
      };
    });
    await click("开启互联");
    const address = page.locator(".device-id");
    await page.waitForFunction(() => document.querySelector(".device-id")?.textContent.includes("/p2p/"));
    const local = await address.textContent();
    const id = local.split("/p2p/").at(-1);
    await request({kind:"enable", enabled:true});
    let remote;
    for (let i=0; i<60 && !remote; i++) {
      await new Promise(r=>setTimeout(r,100));
      remote = (await request({kind:"list"})).addresses.find(a=>a.startsWith("/ip4/127.0.0.1/tcp"));
    }
    assert(remote);
    if (!local.startsWith("/ip4/127.")) {
      await click("显示配对码");
      const code=page.locator(".mesh-qr img");
      await code.waitFor();
      await code.evaluate(el=>el.decode());
      await code.screenshot({path:"target/device-qr.png"});
      await click("收起配对码");
    }
    await request({kind:"pair", name:"A", address:local, tasks:true});
    await page.setViewportSize({width:390,height:820});
    await page.evaluate(()=>window.denyCamera=true);
    await click("扫码添加设备");
    await page.getByRole("alert").filter({hasText:"相机不可用"}).waitFor();
    await page.evaluate(()=>window.denyCamera=false);
    await click("扫码添加设备");
    await page.locator(".mesh-scanner").waitFor();
    await click("取消扫码");
    await page.locator(".mesh-scanner").waitFor({state:"hidden"});
    await click("扫码添加设备");
    await page.locator(".mesh-scanner").waitFor();
    await page.evaluate(()=>window.resolveCode("https://example.org"));
    await page.getByRole("alert").filter({hasText:"配对码无效"}).waitFor();
    await page.getByLabel(/接受此设备发来的任务/).check();
    await click("扫码添加设备");
    await page.locator(".mesh-scanner").waitFor();
    assert.deepEqual(await page.evaluate(()=>window.scanOptions.formats),["QR_CODE"]);
    const advertised = remote.replace("127.0.0.1","192.0.2.1");
    await page.evaluate(address=>window.resolveCode(JSON.stringify({
      protocol:"xihe.device/1",platform:"macos",address,
      alternatives:[address.replace(/tcp\/\d+/, "udp/5002/quic-v1")]
    })),advertised);
    await page.locator(".mesh-preview").waitFor();
    assert.equal(await page.locator(".mesh-preview code").textContent(),remote.split("/p2p/").at(-1));
    assert.equal(await page.getByLabel("另一台设备的地址").inputValue(),advertised);
    assert.match(await page.getByLabel("设备备注").inputValue(),/^Mac · /);
    assert.equal(await page.getByLabel(/接受此设备发来的任务/).isChecked(),false);
    assert.equal(await page.locator(".mesh-peer").count(),0);
    const alternatives=page.locator(".mesh-routes textarea");
    assert.match(await alternatives.inputValue(),/udp\/5002\/quic-v1/);
    await shot("devices-scan");
    await alternatives.fill("");
    await page.getByLabel("设备备注").fill("手机");
    await page.getByLabel("另一台设备的地址").fill(remote);
    await page.getByLabel(/接受此设备发来的任务/).check();
    await click("确认配对");
    await page.locator(".mesh-peer .connected").waitFor({timeout:18000});
    assert.match(await page.locator(".device-path").innerText(),/TCP|QUIC/);
    for (const width of [1240,390,320]) {
      await page.setViewportSize({width,height:820});
      await page.evaluate(()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r))));
      assert.equal(await page.locator(".center").count(), 1);
      assert(await page.locator(".center").evaluate(el=>el.scrollWidth<=el.clientWidth), "device overflow "+width);
      await shot("devices-"+width);
    }
    await page.setViewportSize({width:1240,height:824});
    await page.getByLabel("任务类型").selectOption({label:"分享记忆"});
    await page.locator(".mesh-choices input").first().check();
    await page.getByLabel("任务内容").fill("周五验收");
    await page.locator(".mesh form button.on").last().click();
    await page.getByText("已同步",{exact:true}).waitFor({timeout:12000});
    assert.equal((await request({kind:"list"})).items[0].content.text,"周五验收");
    await request({kind:"send",peers:[id],content:{kind:"ask",title:"review",text:"远程问题"},agent:"",model:"",delay:0});
    await page.getByText("远程问题",{exact:true}).waitFor({timeout:12000});
    await click("拒绝");
    await page.getByText("已拒绝",{exact:true}).waitFor({timeout:12000});
    page.once("dialog",dialog=>dialog.accept());
    await click("移除设备");
    await page.locator(".mesh-peer").waitFor({state:"hidden"});
    page.once("dialog",dialog=>dialog.accept());
    await click("停止互联");
    await page.getByText("开启互联",{exact:true}).waitFor();
    await click("任务中心");
    await page.locator(".section-tabs").waitFor();
    assert.deepEqual(await page.locator(".section-tabs button").allTextContents(),
      ["任务概览","任务看板","任务计划","执行记录"]);
  } finally {
    peer.kill();
    await page.evaluate(()=>window.restoreScanner?.()).catch(()=>{});
  }
};
