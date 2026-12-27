# 工作台拆分前后基准

在同一台 Apple M5 Ultra 上用 Rust 1.101.0、macOS 27.2.1 对比拆分前的应用（`69b9f65`）及完成模块和测试重组后的应用（`7b7d783`）。两个版本都包含相同的 SQLite 迁移和任务委派基础。使用默认开发配置、六个构建任务、已缓存的依赖和各自空的 Cargo 输出目录。

| 指标 | 拆分前 | 拆分后 |
| --- | ---: | ---: |
| 桌面调试构建耗时 | 65.48 秒 | 61.19 秒 |
| 构建期间单进程最大常驻内存 | 2,304.83 MiB | 1,874.56 MiB |
| 未剥离调试程序大小 | 173.85 MiB | 175.92 MiB |
| 启动到首次成功加载 | 62.91 ms | 63.16 ms |
| 后续单次加载平均耗时 | 0.483 ms | 0.495 ms |
| 后台进程峰值常驻内存 | 31.02 MiB | 30.41 MiB |

每个版本各构建一次。`/usr/bin/time -l` 的最大常驻内存只描述进程峰值，不能用来推算所有并发编译任务的内存总和。一次测量不足以确定构建耗时的变化趋势。

运行时交替启动两个版本，各测五轮，表中列出各轮指标的中位数。每轮使用独立空目录，启动真实后台，完成首次加载后再串行发送 200 个 `Load` 请求。计时包含本地套接字、应答解码和快照检查。首轮两个版本的启动都约为 1.4 秒，其余轮次为 58 至 68 毫秒。后续单次加载的两组实测范围有重叠。结果仅覆盖空工作区，不代表大规模会话检索、界面渲染或模型推理。

## 复测

在已安装桌面构建依赖的 macOS 上，从当前仓库根目录运行以下命令。用 `git archive` 导出两个已提交版本，避免改动当前工作区。首次获取依赖时去掉 `--offline`，两边都预热依赖后再测量。

```sh
set -e
work=$(mktemp -d)
for ref in 69b9f65 7b7d783; do
  mkdir "$work/$ref"
  git archive "$ref" | tar -xf - -C "$work/$ref"
  (
    cd "$work/$ref/xihe-app"
    CARGO_TARGET_DIR="$work/build-$ref" /usr/bin/time -l cargo build --offline --locked -p xihe-app -j 6
  )
done
python3 -B xihe-app/scripts/bench_runtime.py --runs 5 --requests 200 \
  "$work/build-69b9f65/debug/xihe-app" "$work/build-7b7d783/debug/xihe-app"
```

[基准脚本](../xihe-app/scripts/bench_runtime.py)也能在 Linux 上对已有程序测量运行时指标。每个程序输出一行 JSON，保留各轮数据。常规 CI 只用当前版本执行一轮，检查运行时能正常启动、返回快照并自动退出。
