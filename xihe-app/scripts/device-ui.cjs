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
    assert.equal(await page.locator("nav .picked").getAttribute("aria-label"),"设备互联");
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
    assert.equal(await page.locator(".mesh-hosting,.mesh-diagnostics").count(),0);
    const settings=page.locator(".mesh-options>summary");
    const expandPeer=async()=>{
      const row=page.locator(".mesh-peer");
      if(!await row.evaluate(el=>el.open)) await row.locator("summary").click();
    };
    await page.setViewportSize({width:390,height:820});
    await page.getByRole("button",{name:"扫码添加设备"}).waitFor();
    assert.equal(await page.locator(".mesh-pair").isVisible(),false);
    assert.equal(await page.locator(".mesh-local-address").isVisible(),false);
    assert.equal(await page.locator(".mesh-qr button").isVisible(),false);
    await shot("devices-simple-phone");
    await click("切换配色");
    await click("切换语言");
    await page.getByRole("button",{name:"Scan device code"}).waitFor();
    await page.setViewportSize({width:320,height:640});
    assert(await page.locator(".devices-page").evaluate(el=>el.scrollWidth<=el.clientWidth));
    await shot("devices-simple-phone-light");
    await click("Switch language");
    await page.getByRole("button",{name:"扫码添加设备"}).waitFor();
    await click("切换配色");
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
    if (!local.startsWith("/ip4/127.") && !local.startsWith("/ip6/::1/")) {
      await click("手动添加");
      await click("显示配对码");
      const code=page.locator(".mesh-qr img");
      await code.waitFor();
      await code.evaluate(el=>el.decode());
      await code.screenshot({path:"target/device-qr.png"});
      await click("收起配对码");
      await click("取消");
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
    await click("手动添加");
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
    assert(!await alternatives.isVisible());
    await page.locator(".mesh-routes summary").click();
    await alternatives.fill("");
    await page.getByLabel("设备备注").fill("手机");
    await page.getByLabel("另一台设备的地址").fill(remote);
    await page.getByLabel(/接受此设备发来的任务/).check();
    await click("确认配对");
    await page.locator(".mesh-peer .connected").waitFor({timeout:18000});
    assert.equal(await page.locator(".mesh-pair").isVisible(),false);
    assert.equal(await page.locator(".mesh-peer code").isVisible(),false);
    assert.equal(await page.locator(".mesh-send form").isVisible(),false);
    for (const width of [1240,390,320]) {
      await page.setViewportSize({width,height:820});
      await page.evaluate(()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r))));
      assert.equal(await page.locator(".center").count(), 1);
      assert(await page.locator(".center").evaluate(el=>el.scrollWidth<=el.clientWidth), "device overflow "+width);
      await shot("devices-"+width);
    }
    await page.setViewportSize({width:1240,height:824});
    await expandPeer();
    assert.match(await page.locator(".device-path").innerText(),/TCP|QUIC/);
    await click("编辑连接");
    assert.equal(await page.getByLabel("设备备注").inputValue(),"手机");
    assert(await page.getByLabel(/接受此设备发来的任务/).isChecked());
    await click("取消");
    await page.locator(".mesh-peer summary").click();
    await page.locator(".mesh-send>summary").click();
    await page.getByLabel("任务类型").selectOption({label:"分享记忆"});
    await page.locator(".mesh-send .mesh-choices input").first().check();
    await page.getByLabel("任务内容").fill("周五验收");
    await page.locator(".mesh-send form button.on").click();
    await page.locator(".mesh-history>summary").click();
    await page.getByText("已同步",{exact:true}).waitFor({timeout:12000});
    assert.equal((await request({kind:"list"})).items[0].content.text,"周五验收");
    await page.locator(".mesh-history>summary").click();
    await page.locator(".mesh-send>summary").click();
    await request({kind:"send",peers:[id],content:{kind:"ask",title:"review",text:"远程问题"},agent:"",model:"",delay:0});
    await page.getByText("远程问题",{exact:true}).waitFor({timeout:12000});
    assert.equal(await page.locator(".mesh-history").evaluate(el=>el.open),false);
    await shot("devices-simple-review");
    await click("拒绝");
    await page.locator(".mesh-approvals").waitFor({state:"hidden"});
    await page.locator(".mesh-history>summary").click();
    await page.getByText("已拒绝",{exact:true}).waitFor({timeout:12000});
    await expandPeer();
    page.once("dialog",dialog=>dialog.accept());
    await click("移除设备");
    await page.locator(".mesh-peer").waitFor({state:"hidden"});
    // v2 handshake over real libp2p. Neither side enters the other's address.
    const desktop = await request({kind:"revoke",peer:id});
    const endpoint = desktop.addresses.find(a=>!a.startsWith("/ip4/127.") && !a.startsWith("/ip6/::1/"));
    if (endpoint) {
      const scan = async () => {
        const invitation = await request({kind:"invite",address:endpoint});
        assert.equal(JSON.parse(invitation.pairing.code).protocol,"xihe.device/2");
        await click("扫码添加设备");
        await page.locator(".mesh-scanner").waitFor();
        await page.evaluate(code=>window.resolveCode(code), invitation.pairing.code);
        await page.getByText("请在电脑上确认配对", {exact:true}).waitFor({timeout:20000});
        const pending = await request({kind:"list"});
        assert.equal(pending.pairing.remote,id);
        assert.equal(pending.pairing.status,"confirm");
        assert.equal(pending.peers.length,0);
        assert.equal(await page.locator(".mesh-peer").count(),0);
      };
      await scan();
      await request({kind:"answer_pairing",peer:id,accept:false});
      await page.getByText(/配对已拒绝/).waitFor({timeout:10000});
      await scan();
      const approved = await request({kind:"answer_pairing",peer:id,accept:true});
      assert.equal(approved.peers[0].address,"/p2p/"+id);
      assert.equal(approved.peers[0].tasks,false);
      await page.getByText("配对成功",{exact:true}).waitFor({timeout:12000});
      await page.locator(".mesh-peer .connected").waitFor({timeout:12000});
      await expandPeer();
      await page.locator(".mesh-peer").getByText("仅接收分享",{exact:true}).waitFor();
      assert.equal(await page.getByLabel("另一台设备的地址").inputValue(),"");
      await shot("devices-automatic-pairing");
      page.once("dialog",dialog=>dialog.accept());
      await click("移除设备");
      await page.locator(".mesh-peer").waitFor({state:"hidden"});
    }
    await settings.click();
    page.once("dialog",dialog=>dialog.accept());
    await click("停止互联");
    await page.getByText("开启互联",{exact:true}).waitFor();
    // Drive the desktop half as well, using the same QR payload as the image.
    await page.evaluate(()=>window.restoreScanner());
    if (endpoint) {
      await request({kind:"revoke",peer:id});
      // The address menu may already be open when the background lookup completes.
      // Return a LAN-only snapshot first and deliver public candidates on the next poll.
      await page.evaluate(()=>{
        Object.defineProperty(navigator,"clipboard",{configurable:true,value:{
          writeText:async text=>{window.copiedAddress=text;}
        }});
        const core=window.__TAURI__.core;
        const invoke=core.invoke;
        let polls=0;
        core.invoke=async(cmd,args)=>{
          const req=args.request;
          if(req?.op!=="devices" || req.action.kind!=="changes") return invoke(cmd,args);
          const s=await invoke(cmd,{...args,request:{op:"devices",action:{kind:"list"}}});
          const port=s?.addresses.find(a=>a.startsWith("/ip4/") && !a.startsWith("/ip4/127."))?.split("/")[4];
          if(!s?.enabled || !port) return s;
          const checking=!window.releaseAddress;
          polls++;
          const base="/ip4/11.12.13.14/";
          const peer="/p2p/"+s.identity;
          s.version="sample-"+polls;
          s.hosting.auto_map=true;
          Object.assign(s.diagnostics,{automatic:true,checking,checked:!checking,
            nat:checking?"unknown":"varies",gateway:"missing",
            ipv4:checking?null:"11.12.13.14",
            candidates:checking?[]:[base+"tcp/"+port+peer,base+"udp/"+port+"/quic-v1"+peer]});
          return s;
        };
      });
      const opened=Date.now();
      await click("开启互联");
      await page.locator(".mesh-hosting").waitFor({state:"attached"});
      await page.waitForFunction(()=> {
        const a=document.querySelector(".device-id")?.textContent;
        return a?.includes("/p2p/") && !a.startsWith("/ip4/127.") && !a.startsWith("/ip6/::1/");
      });
      assert.equal(await page.locator(".mesh-diagnostics").isVisible(),false);
      assert.equal(await page.locator(".mesh-local-address").isVisible(),false);
      await shot("devices-simple-desktop");
      await settings.click();
      const menu=page.getByRole("combobox",{name:"本机连接地址"});
      const list=page.getByRole("listbox",{name:"本机连接地址"});
      const rows=list.getByRole("option");
      const original=await page.locator(".device-id").textContent();
      const originalLabel=await menu.innerText();
      assert.match(originalLabel,/局域网/);
      const mainCopy=page.locator(".mesh-local-address>button");
      assert.equal((await menu.boundingBox()).height,(await mainCopy.boundingBox()).height);
      await menu.click();
      await list.waitFor();
      assert.equal(await rows.filter({hasText:"11.12.13.14"}).count(),0);
      await page.evaluate(()=>{window.releaseAddress=true;});
      const candidate=rows.filter({hasText:"11.12.13.14"});
      await candidate.waitFor();
      console.log("Public candidates appeared after",Date.now()-opened,"ms");
      assert.match(await candidate.innerText(),/公网 IPv4 .*未验证/);
      assert(await candidate.isDisabled());
      assert.equal(await page.locator(".mesh-public").isVisible(),false);
      await shot("devices-public-candidate");
      const options=await rows.allTextContents();
      assert(!options.some(label=>/QUIC|TCP|127\.0\.0\.1|::1/.test(label)));
      assert.equal(options.filter(label=>label.includes("11.12.13.14")).length,1);
      assert.equal(options.filter(label=>label.includes(original.split("/")[2]+":"+original.split("/")[4])).length,1);
      assert.equal(await list.locator('[aria-disabled=true]').count(),1);
      await candidate.click({force:true});
      assert.equal(await list.isVisible(),true);
      assert.equal(await list.locator('[aria-selected=true]').innerText(),originalLabel);
      assert.equal(await menu.innerText(),originalLabel);
      assert.equal(await page.locator(".device-id").textContent(),original);
      await page.setViewportSize({width:320,height:820});
      assert(await list.evaluate(el=>el.scrollWidth<=el.clientWidth));
      assert(await menu.locator("span").evaluate(el=>el.scrollWidth<=el.clientWidth));
      assert.equal((await menu.boundingBox()).height,(await mainCopy.boundingBox()).height);
      await shot("devices-picker-mobile");
      await page.setViewportSize({width:1240,height:824});
      await page.keyboard.press("Escape");
      await list.waitFor({state:"hidden"});
      await shot("devices-picker-closed");
      await page.setViewportSize({width:960,height:540});
      await menu.click();
      await page.waitForFunction(()=>{
        const box=document.querySelector("#mesh-address-list").getBoundingClientRect();
        return box.height>0 && box.bottom<=window.innerHeight;
      });
      await shot("devices-picker-short");
      await menu.press("Tab");
      await list.waitFor({state:"hidden"});
      await page.setViewportSize({width:1240,height:824});
      await menu.click();
      await list.waitFor();
      await mainCopy.click();
      await list.waitFor({state:"hidden"});
      assert.equal(await page.evaluate(()=>window.copiedAddress),original);
      await page.locator(".mesh-connection summary").click();
      assert.equal(await page.locator(".mesh-connection .mesh-transport").count(),2);
      const publicAddress="公网 IPv4 11.12.13.14:"+original.split("/")[4];
      await page.locator(".mesh-connection .mesh-public").getByText(publicAddress,{exact:true}).waitFor();
      const secondary=page.locator(".mesh-connection .mesh-transport").filter({has:page.locator("strong",{hasText:"TCP"})});
      await secondary.getByRole("button").click();
      assert.equal(await page.evaluate(()=>window.copiedAddress),await secondary.locator("code").innerText());
      await page.locator(".mesh-connection summary").click();
      await settings.click();
      await page.evaluate(()=>window.restoreScanner());
      await click("显示配对码");
      await page.locator(".mesh-qr img").evaluate(el=>el.decode());
      await shot("devices-simple-code");
      const payload = await page.evaluate(async()=>(
        await window.rust({op:"devices",action:{kind:"list"}})).Ok.pairing.code);
      const invitation=JSON.parse(payload);
      assert(!payload.includes("11.12.13.14"),"Unverified exit candidate leaked into QR");
      assert.equal(invitation.protocol,"xihe.device/2");
      assert.match(invitation.address,/\/udp\/\d+\/quic-v1\//);
      assert(invitation.alternatives.includes(invitation.address.replace(/\/udp\/(\d+)\/quic-v1\//,"/tcp/$1/")));
      await request({kind:"join",code:payload});
      const confirm = page.locator(".mesh-handshake");
      await confirm.getByText("收到配对请求",{exact:true}).waitFor({timeout:20000});
      assert.equal(await confirm.locator("code").innerText(), desktop.identity);
      await shot("devices-desktop-confirm");
      await confirm.getByRole("button",{name:"确认配对",exact:true}).click();
      await page.getByText("配对成功",{exact:true}).waitFor();
      await page.locator(".mesh-peer .connected").waitFor({timeout:12000});
      for (let i=0; i<60 && !(await request({kind:"list"})).peers.length; i++) {
        await page.waitForTimeout(100);
      }
      assert.equal((await request({kind:"list"})).peers[0].id,id);
      await shot("devices-simple-connected");
      await settings.click();
      await page.locator(".mesh-connection summary").click();
      assert.match(await page.locator(".mesh-active-path").innerText(),/TCP|QUIC|中继/);
      await page.locator(".mesh-connection summary").click();
      await page.locator(".mesh-network>summary").click();
      const automatic = page.getByRole("checkbox",{name:"自动检测"});
      assert(await automatic.isChecked());
      await automatic.click();
      await page.waitForFunction(()=>!document.querySelector(".mesh-diagnostics input").checked);
      // Feed the UI a synthetic dual-stack sample without using an external service.
      await page.evaluate(()=>{
        const core=window.__TAURI__.core;
        const invoke=core.invoke;
        core.invoke=async(cmd,args)=>{
          const req=args.request;
          if (req?.op!=="devices" || req.action.kind!=="diagnose" || req.action.automatic!=null) {
            return invoke(cmd,args);
          }
          const s=await invoke(cmd,{...args,request:{op:"devices",action:{kind:"list"}}});
          if(window.onlyLocalhost){
            s.addresses=s.addresses.filter(a=>a.startsWith("/ip4/127.") || a.startsWith("/ip6/::1/"));
            s.verified=[];
            s.peers=[];
            return s;
          }
          const addr=prefix=>prefix+"/p2p/"+s.identity;
          const tcp=addr("/ip6/2001:db9::1/tcp/47001");
          const quic=addr("/ip6/2001:db9::1/udp/47001/quic-v1");
          const candidates=[addr("/ip4/11.12.13.14/tcp/47003"),addr("/ip4/11.12.13.14/udp/47003/quic-v1")];
          s.addresses.push(tcp,quic);
          s.verified=window.bothVerified?[tcp,quic]:[tcp];
          s.hosting.auto_map=true;
          Object.assign(s.diagnostics,{ipv4:"11.12.13.14",ipv6:"2001:db9::1",
            checked:true,nat:"varies",gateway:"missing",failed:window.bothVerified?[]:[quic],candidates});
          return s;
        };
      });
      await click("立即检测");
      await page.getByText("映射随目标变化",{exact:true}).waitFor();
      await page.getByText("未发现网关",{exact:true}).waitFor();
      await menu.click();
      assert.equal(await list.locator('[aria-disabled=true]').count(),1);
      const publicV6=rows.filter({hasText:"[2001:db9::1]:47001"});
      assert.equal(await publicV6.count(),1);
      await publicV6.click();
      await list.waitFor({state:"hidden"});
      assert.match(await menu.innerText(),/公网 IPv6.*部分通过/);
      await menu.press("Home");
      await menu.press("Enter");
      assert.equal(await menu.innerText(),originalLabel);
      await menu.press("ArrowDown");
      await menu.press("ArrowDown");
      assert.equal(await menu.getAttribute("aria-activedescendant"),await publicV6.getAttribute("id"));
      await menu.press("Enter");
      assert.match(await menu.innerText(),/公网 IPv6.*部分通过/);
      await page.locator(".mesh-connection summary").click();
      assert.match(await page.locator(".mesh-reachability").innerText(),/已通过 AutoNAT/);
      const details=page.locator(".mesh-connection");
      assert.match(await details.innerText(),/回连失败/);
      assert.match(await details.locator(".device-id").innerText(),/tcp\/47001/);
      assert.equal(await details.locator(".mesh-transport button").count(),1);
      await mainCopy.click();
      assert.match(await page.evaluate(()=>window.copiedAddress),/tcp\/47001/);
      await page.evaluate(()=>{ window.bothVerified=true });
      await click("立即检测");
      await page.waitForFunction(()=>document.querySelector(".device-id").textContent.includes("/udp/47001/quic-v1"));
      assert.match(await menu.innerText(),/公网 IPv6.*回连通过/);
      assert.equal(await details.locator(".mesh-ports").filter({hasText:"[2001:db9::1]"}).count(),0);
      assert.equal(await details.locator(".mesh-transport button").count(),2);
      await mainCopy.click();
      assert.match(await page.evaluate(()=>window.copiedAddress),/udp\/47001\/quic-v1/);
      await shot("devices-connection-details");
      const publicRow=page.locator(".mesh-ports").filter({hasText:"11.12.13.14"});
      const ports=await publicRow.innerText();
      assert.match(ports,/公网 IPv4 11\.12\.13\.14:47003/);
      assert.match(ports,/QUIC \(UDP\) · 未验证/);
      assert.match(ports,/TCP · 未验证/);
      assert.equal(ports.match(/47003/g).length,1);
      await publicRow.locator("button").click();
      await page.locator(".mesh-advanced summary").click();
      assert.match(await page.locator(".mesh-advanced").innerText(),/127\.0\.0\.1/);
      assert.equal(await page.locator(".mesh-advanced .mesh-qr").count(),0);
      await click("填入检测结果");
      assert.equal(await page.locator(".mesh-hosting input[inputmode=decimal]").inputValue(),"11.12.13.14");
      assert.equal((await page.evaluate(async()=>(
        await window.rust({op:"devices",action:{kind:"list"}})).Ok.hosting.public_ip)),"");
      await page.evaluate(()=>{window.onlyLocalhost=true;});
      await click("立即检测");
      await menu.getByText("暂无可用于配对的地址").waitFor();
      assert(await mainCopy.isDisabled());
      assert(await page.locator(".mesh-qr button").isDisabled());
      assert(await menu.isDisabled());
      await page.evaluate(()=>window.restoreScanner());
      page.once("dialog",dialog=>dialog.accept());
      await click("停止互联");
      await page.getByText("开启互联",{exact:true}).waitFor();
    }
    await click("任务中心");
    await page.locator(".side-links").waitFor();
    assert.deepEqual(await page.locator(".side-links button").allTextContents(),
      ["任务概览","任务看板","任务计划","执行记录"]);
  } finally {
    peer.kill();
    await page.evaluate(()=>window.restoreScanner?.()).catch(()=>{});
  }
};
