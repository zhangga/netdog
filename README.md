# NetDog

NetDog 是面向游戏客户端到 Dedicated Server（DS）链路的轻量网络诊断工具。当前版本已经具备可测试的命令行 MVP：在 DS 上运行一个独立 UDP Probe，Windows 客户端在游戏期间持续记录链路与本机路由网卡状态，最后生成一份 `.ndog` 记录和可离线查看的 HTML 报告。

它不依赖 UE 插件，不抓取游戏 UDP 数据，也不注入游戏进程。客户端无需安装、管理员权限或内核驱动。

## 当前可测试能力

- `serve`：在 DS 上启动独立 UDP Probe 端点
- `probe`：执行一次短时连通性、RTT 和 Probe 丢失检查
- `record`：按固定节奏持续记录，可按时长、指定游戏 PID 退出或 `Ctrl+C` 结束
- `inspect`：快速查看 `.ndog` 会话摘要，支持 JSON
- `report`：从 `.ndog` 生成单文件 HTML 报告
- Windows 普通权限采集：目标路由网卡状态、整张网卡计数、指定 PID 的本地 UDP 绑定端点
- 异常事件：Probe 中断/恢复、高延迟开始/恢复、父进程退出、采集错误等
- 写入期间使用 SQLite WAL；正常结束会切回单文件模式并标记 `completed`，未正常结束的会话仍可能以 `recording` 状态读取

这里的 `probe_loss_ratio` 是 **NetDog Probe 往返事务丢失率**，不是 UE 游戏包的真实丢包率。它不能区分上行丢包、下行丢包、服务端调度延迟、限流或 Probe 端口被防火墙拦截。

## 三分钟快速测试

以下示例假设 DS 地址为 `203.0.113.10`，UDP Probe 端口为 `39090`。请替换成实际地址。

在 DS 上启动服务：

```powershell
.\netdog.exe serve --listen 0.0.0.0:39090
```

DS 主机防火墙以及云安全组/ACL 必须允许客户端访问入站 UDP `39090`。Windows Server 可由管理员执行：

```powershell
New-NetFirewallRule `
  -DisplayName "NetDog UDP Probe 39090" `
  -Direction Inbound `
  -Protocol UDP `
  -LocalPort 39090 `
  -Action Allow
```

在测试客户端先做短探测：

```powershell
.\netdog.exe probe --target 203.0.113.10:39090 --count 10
```

再记录 60 秒并生成报告：

```powershell
.\netdog.exe record `
  --target 203.0.113.10:39090 `
  --output .\test-session.ndog `
  --duration-secs 60

.\netdog.exe inspect --input .\test-session.ndog
.\netdog.exe report --input .\test-session.ndog
Start-Process .\test-session.html
```

`report` 未指定 `--output` 时，会把报告写到输入文件同目录、同名的 `.html` 文件。已有的 `.ndog` 不会被覆盖，请为每次测试使用新的输出文件名。

## 跟随游戏进程记录

先取得游戏进程 PID，再让 NetDog 在该进程退出时自动结束：

```powershell
$gameProcess = Get-Process -Name "YourGame-Win64-Shipping" |
  Select-Object -First 1

.\netdog.exe record `
  --target 203.0.113.10:39090 `
  --output .\game-session.ndog `
  --parent-pid $gameProcess.Id `
  --quiet
```

`--quiet` 只隐藏成功结束时的终端摘要，错误仍会输出。也可以同时指定 `--parent-pid` 和 `--duration-secs`，此时父进程退出或时长到期，任一条件先发生就停止记录。当前 MVP 不会自动查找游戏 PID，也不会自动随游戏启动；Launcher 可直接用上述参数拉起它。

## 常用参数

```text
serve  --listen <IP:PORT>                       默认 0.0.0.0:39090
probe  --target <IP:PORT> [--count 10]
       [--interval-ms 1000] [--timeout-ms 3000] [--json]
record --target <IP:PORT> --output <FILE.ndog>
       [--duration-secs N] [--parent-pid PID]
       [--interval-ms 1000] [--timeout-ms 3000]
       [--high-latency-ms 150] [--quiet]
inspect --input <FILE.ndog> [--json]
report  --input <FILE.ndog> [--output <FILE.html>]
```

`record` 的 `--duration-secs` 与 `--parent-pid` 至少提供一个；`probe` / `record` 的采样数、`--interval-ms`、`--timeout-ms` 必须大于 `0`。一次性 `probe` 最多接受 100,000 个样本。
当前 `--target` 接受 IP 地址和端口（IPv6 使用 `[地址]:端口` 形式），不做 DNS 主机名解析。

## 输出如何理解

- `.ndog`：SQLite 会话文件，保存 Probe 样本、事件、路由网卡快照和会话元数据，是后续分析的原始输入。
- `reply`：在超时前收到匹配回复。
- `timeout`：在 Deadline 前没有收到匹配回复。
- `late`：已经判定超时后才收到回复，仍计为本次可用性失败。
- `incomplete`：会话停止时仍在等待、尚未完成 `reply` / `timeout` / `late` 分类的 Probe；它单独计入 `incomplete_count`，不计为丢失，也不进入 `sample_count`。
- `sample_count`：已经完成 `reply` / `timeout` / `late` 分类的样本数，不含 `incomplete`。
- `probe_loss_ratio`：`(timeout + late) / sample_count`，只描述已经完成分类的独立 Probe 往返。
- RTT：客户端使用单调时钟测得的 Probe 往返耗时；握手耗时不进入 RTT。
- `rtt_sample_count`：一次性 `probe` 的 RTT 汇总实际使用的成功样本数；允许范围内会保留本次命令的全部成功 RTT。
- `outage_started`：连续 3 个失败样本后产生；首次成功样本产生 `outage_recovered`。
- `high_latency_started`：连续 3 个成功样本超过阈值后产生；连续 3 个正常 RTT 样本产生 `high_latency_recovered`。
- 路由网卡流量、错误和丢弃计数覆盖整张网卡，不是游戏进程专属流量。

正常按时长或父进程退出停止时，尾部可能存在 `incomplete`，这是预期行为，不能解读为网络丢包。数量会受 Probe 间隔、超时和停止时刻影响；`inspect` 文本/JSON 和 HTML 的 “Incomplete at stop” 会单独展示。

HTML 报告包含会话摘要、采集参数、RTT 时间线、路由网卡概览、事件和最近 200 条 Probe 明细；完整样本仍保存在 `.ndog` 中。采样间隔、超时、高延迟阈值和工具版本也会随 `session_started` 事件保存。

## 构建与验证

需要 Rust stable 工具链：

```powershell
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo build --release
```

Windows 发布文件位于 `target/release/netdog.exe`。当前 MVP 的系统指标采集和端到端流程以 Windows x64 为验证目标；其他平台的 `serve` / `probe` 可从源码构建，但系统指标能力不应视为已验证。

## 无侵入与数据边界

- 不使用 UE 插件
- 不注入或读取游戏进程内存
- 不安装 Npcap、WinDivert 或内核驱动
- 客户端不要求管理员权限，不创建系统服务
- 不抓包，不记录游戏 UDP 正文
- 不上传数据；`.ndog` 和 HTML 均保存在本地
- 指定 PID 时只读取进程是否存活及其本地 UDP 绑定端点

`.ndog` 会包含测试时间、Probe 目标地址、可选的父进程 PID、本地 UDP 绑定地址、路由网卡名称/索引/计数以及链路样本。HTML 会展示其中的会话标识、目标、网卡概览、事件明细和部分 Probe 样本。对外分享任一种文件前，都请按团队的数据管理要求处理。

## 当前已知边界

- 独立 Probe 衡量到 DS 同机端点的链路表现，不能替代 UE 游戏包级遥测。
- Windows UDP 端口表只提供本地绑定端点，不提供指定游戏流的远端、流量、RTT、抖动或真实丢包。
- `.ndog` 当前不做环形覆盖、大小上限或自动轮转，长时间记录会持续增长。
- 当前没有 GUI、托盘、自动 PID 发现、Launcher 集成、云上传或报告自动打开。
- `record` 拒绝覆盖已有 `.ndog`，但 `report` 会覆盖同名 HTML；需要保留旧报告时请换一个 `--output` 路径。
- `report` 拒绝把 HTML 输出到与输入 `.ndog` 相同的路径，避免覆盖原始会话文件。
- DS Probe 重启或 Cookie 失效后，客户端会在连续 3 次超时后提前重新握手；正常情况下仍每 20 秒刷新 Cookie。
- 强制结束进程或断电可能留下 `.ndog-wal` / `.ndog-shm` 辅助文件；搬运未正常结束的会话时应连同它们一起保留。
- Probe 端口被拦截、服务端限流和服务端忙都可能表现为 Probe 超时，报告无法单独判定根因。

完整测试步骤见 [`docs/testing-guide.md`](docs/testing-guide.md)，协议细节见 [`docs/protocol-v1.md`](docs/protocol-v1.md)。
