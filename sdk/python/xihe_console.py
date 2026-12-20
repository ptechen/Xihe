"""Local operator view. Pass live host objects to serve(), or render a private HTML snapshot."""
from collections import deque
from html import escape
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import threading
import time


def snapshot(*, study=None, pipeline=None, strategies=None, cluster=None, metrics=None):
    view = dict(now=time.time(), topics=[], versions=[], trials=[], workers=[], samples=[])
    if study is not None:
        with study.lock:
            used, paused = study.db.execute("SELECT used,paused FROM campaigns WHERE id=?",
                                           (study.campaign,)).fetchone()
            view.update(used=used, budget=study.budget, paused=bool(paused))
            rows = study.db.execute("""SELECT a.name,a.misses,a.expires,a.evidence,g.template
                FROM agenda a LEFT JOIN gaps g ON g.id=a.id AND g.name=a.name
                WHERE a.id=? AND NOT EXISTS(SELECT 1 FROM revoked r WHERE r.id=a.id AND r.name=a.name)
                ORDER BY a.misses DESC,a.due LIMIT 50""",(study.campaign,))
            for name, misses, expires, evidence, parent in rows:
                sources = len(json.loads(evidence)) if evidence and expires > view["now"] else 0
                view["topics"].append([parent, name, misses, sources])
    if pipeline is not None:
        with pipeline.lock:
            view["queue"] = pipeline.training_status()
            view["versions"] = pipeline.versions()[-20:][::-1]
            view["active"] = pipeline.route["current"]
    if strategies is not None:
        with strategies.lock:
            view["trials"] = list(strategies.db.execute(
                "SELECT id,total,gains,losses,outcome FROM trials ORDER BY id DESC LIMIT 20"))
    if cluster is not None:
        page = cluster.monitor()
        view["capability"], view["more"] = page["capability"], page["workers_more"]
        view["workers"] = [(w["name"], w["running"]) for w in page["workers"]]
    if metrics is not None:
        root = Path(metrics)
        view["health"] = json.loads((root/"xihe.json").read_text())
        if (root/"samples.jsonl").exists():
            with (root/"samples.jsonl").open() as src:
                for line in deque(src, maxlen=180):
                    if line.endswith("\n"):
                        view["samples"].append(json.loads(line))
    return view


def label(value):
    return {"idle":"空闲", "queued":"待训练", "running":"训练中", "failed":"训练失败",
            "waiting":"等待样本", "canary":"灰度评审", "withdrawn":"已撤销", "active":"已生效",
            "rejected":"已拒绝", "promoted":"已采用", "rollback":"已回退", "stale":"已过期",
            "interrupted":"已中断"}.get(value, value)


def text(value):
    return escape(str(value))


def table(labels, rows, empty):
    if not rows:
        return '<p class="empty">'+text(empty)+'</p>'
    headers = "".join("<th>"+text(label)+"</th>" for label in labels)
    body = "".join("<tr>"+"".join("<td>"+text(v)+"</td>" for v in row)+"</tr>" for row in rows)
    return f'<div class="scroll"><table><thead><tr>{headers}</tr></thead><tbody>{body}</tbody></table></div>'


def chart(samples):
    if len(samples) < 2:
        return '<p class="empty">至少需要两次采样才能绘制吞吐曲线。</p>'
    rates = [(b["tasks"]-a["tasks"])/max(1,b["elapsed"]-a["elapsed"])
             for a,b in zip(samples,samples[1:])]
    peak = max(1,max(rates))
    points = " ".join(f"{i*600/max(1,len(rates)-1):.1f},{150-125*r/peak:.1f}" for i,r in enumerate(rates))
    return f'''<figure><span>任务吞吐量</span><b>峰值 {peak:,.1f} 次 / 秒</b>
    <svg viewBox="0 0 600 158" role="img" aria-label="近期每秒完成任务数">
    <defs><linearGradient id="water" x2="0" y2="1"><stop stop-color="#13797c" stop-opacity=".28"/>
    <stop offset="1" stop-color="#13797c" stop-opacity=".03"/></linearGradient></defs>
    <path d="M0 25H600 M0 87H600 M0 150H600" stroke="#cfdee5" fill="none" stroke-dasharray="4 4"/>
    <polygon points="0,150 {points} 600,150" fill="url(#water)"/>
    <polyline points="{points}" fill="none" stroke="#13797c" stroke-width="2.5"/></svg>
    <small>最近 {int(samples[-1]["elapsed"]-samples[0]["elapsed"])} 秒 · {len(samples)} 次采样</small></figure>'''


def render(view, *, live=False, control=False):
    health, samples = view.get("health",{}), view["samples"]
    status = "自动刷新 · 5 秒" if live else "离线快照"
    stamp = time.strftime("%Y-%m-%d %H:%M:%S",time.localtime(view["now"]))
    body = f'''<header><strong>◉　羲和 <span>Xihe</span></strong><small>{status}　{stamp}</small></header>
    <main><h1>运行与学习</h1><div class="split"><section><h2>运行负载</h2>'''
    if health:
        if view["now"] - health["timestamp"] > 90:
            body += '<p class="warning">指标已超过 90 秒未更新</p>'
        memory = f'{int(samples[-1]["rss_kib"])/1024:.1f} MiB' if samples else "—"
        body += f'''<div class="stats"><div>完成任务<b>{int(health["tasks"]):,}</b></div>
        <div>延迟 P95<b>{int(health["p95_ms"])} ms</b></div><div>常驻内存<b>{memory}</b></div></div>'''
        body += chart(samples)
    else:
        body += '<p class="empty">尚未接入运行指标</p>'
    body += '</section><section><h2>自主学习</h2>'
    if "budget" in view:
        used, budget = int(view["used"]), int(view["budget"])
        action = "resume" if view["paused"] else "pause"
        button_label = "恢复学习" if view["paused"] else "暂停学习"
        state = "已暂停" if view["paused"] else ("预算已用完" if used >= budget else "可学习")
        body += f'''<p>{state}　已用 {used} / {budget} 次</p>
            <progress max="{budget}" value="{used}"></progress>'''
        if control:
            body += f'<form method="post" action="{action}"><button>{button_label}</button></form>'
    else:
        body += '<p class="empty">尚未连接学习计划</p>'
    if "queue" in view:
        body += f'<h3>训练队列</h3><p>{text(label(view["queue"]["state"]))} · 累计失败 {int(view["queue"]["failures"])} 次</p>'
    body += '</section></div><section><h2>主题与证据</h2>'
    body += table(["主题关系","未通过次数","有效来源数"],
                  [(f"{parent} → 衍生主题 {name[4:12]}" if parent else name,n,s) for parent,name,n,s in view["topics"]],
                  "暂无学习主题")
    body += '</section><div class="split"><section><h2>模型沿革</h2>'
    body += table(["版本","来源","样本","状态"],[(n[:10], p[:10] if p else "基础模型",c,label(s))
                  for n,p,c,s in view["versions"]],"暂无模型版本")
    body += '</section><section><h2>策略实验</h2>'
    body += table(["轮次","题数","新增","退步","结论"],[[label(x) if x is not None else "—" for x in row]
                  for row in view["trials"]],"暂无实验记录")
    body += '</section></div><section><h2>集群拓扑</h2>'
    if view.get("more"):
        body += '<p class="warning">当前仅显示前 256 个工作节点</p>'
    body += table(["能力 → 工作者","运行中"],[(str(view["capability"])+" → "+name,n)
                  for name,n in view["workers"]],"暂无在线工作者")
    refresh = '<meta http-equiv="refresh" content="5">' if live else ""
    style = Path(__file__).with_name("xihe_console.css").read_text()
    return f'''<!doctype html><html lang="zh-CN"><meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">{refresh}
    <title>羲和 · 运行与学习</title><style>{style}</style><body>{body}</section></main></body></html>'''


def server(**sources):
    """Keep the random URL private. The caller owns the server lifetime."""
    prefix = "/" + secrets.token_hex(24) + "/"
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path != prefix or self.headers.get("Host") != host:
                return self.send_error(404)
            try:
                with lock:
                    html = render(snapshot(**sources), live=True, control=sources.get("study") is not None)
            except Exception:
                return self.send_error(503, "Snapshot unavailable")
            self.send_response(200)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Referrer-Policy", "no-referrer")
            self.send_header("Content-Security-Policy",
                             "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'")
            self.send_header("Content-Type","text/html; charset=utf-8")
            self.end_headers()
            self.wfile.write(html.encode())

        def do_POST(self):
            study = sources.get("study")
            if (study is None or self.headers.get("Host") != host
                    or self.headers.get("Origin") != "http://" + host
                    or self.path not in (prefix+"pause", prefix+"resume")):
                return self.send_error(403)
            study.pause(self.path == prefix+"pause")
            self.send_response(303)
            self.send_header("Location", prefix)
            self.end_headers()

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    host = "127.0.0.1:" + str(httpd.server_port)
    return httpd, "http://" + host + prefix
