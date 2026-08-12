# NetDog

NetDog 是面向游戏客户端到 Dedicated Server（DS）链路的轻量网络诊断工具。玩家只需在 Windows 客户端双击运行；NetDog 自动等待游戏和匹配日志，进入战场后通过游戏日志 Ping、Windows 原生 ICMP、路由和网卡状态记录网络，离开战场后生成 `.ndog` 和可离线查看的 HTML 报告。DS 不需要安装或运行 NetDog。

它不依赖 UE 插件，不抓取游戏 UDP 数据，也不注入游戏进程。客户端无需安装、管理员权限或内核驱动。

## 当前可测试能力

- 双击 `netdog.exe`：零配置打开原生 Windows 状态界面，不填写进程名或 DS 地址
- 自动匹配联动：识别游戏后只读跟随 UE 日志，从 `LogLoad: LoadMap:` 提取游戏 DS
- 战场信息：本机界面显示 DS、玩家 ID、Match ID、Level ID 和地图名，不显示或保存 token
- 实时链路：录制期间显示当前 ICMP RTT、最近 60 次 ICMP 滚动丢失率和游戏日志 Ping
- DS 帧率：进入战场后按 DS `IP:端口` 打开最近 15 分钟 Grafana 单面板曲线，每 10 秒刷新；营地地图 `CampMap` 不加载面板
- 自动会话：进入远端地图开始记录，回到本地地图、切换 DS 或退出游戏时安全结束/切换
- 本地管理：录制期间可安全停止，完成后可打开最近报告；非录制状态下可一键删除本地监控数据
- 游戏异常：识别 UE 日志中的移动积压/疑似高 Ping 警告并写入报告
- `serve` / `probe` / `record`：保留给开发和网络实验室的可选 UDP 诊断命令，不是玩家启动流程的依赖
- `inspect`：快速查看 `.ndog` 会话摘要，支持 JSON
- `report`：从 `.ndog` 生成单文件 HTML 报告
- Windows 普通权限采集：目标路由网卡状态、整张网卡计数、指定 PID 的本地 UDP 绑定端点
- 异常事件：Probe 中断/恢复、高延迟开始/恢复、父进程退出、采集错误等
- 写入期间使用 SQLite WAL；正常结束会切回单文件模式并标记 `completed`，未正常结束的会话仍可能以 `recording` 状态读取

界面和自动报告中的丢失率是 **ICMP Echo 无响应比例**，不是 UE 游戏 UDP 包的真实丢包率。ICMP 可能被屏蔽、限速或采用不同优先级；因此必须结合游戏日志 Ping、游戏网络警告和网卡/路由状态一起判断。

## 三分钟快速测试

Windows 客户端直接双击 `netdog.exe`：

1. NetDog 自动识别拥有可见主窗口的 `*-Win64-Shipping.exe` 游戏进程。
2. NetDog 只读跟随 `%LOCALAPPDATA%\<游戏名>\Saved\Logs\<游戏名>.log`，等待远端 `LoadMap`。
3. 匹配进入战场后，从日志提取游戏 DS IP 和游戏端口，并直接对 DS IP 做客户端 ICMP 测量。
4. 界面显示 DS、玩家 ID、Match ID、Level ID、地图名、当前 ICMP RTT、近 60 次 ICMP 丢失率、游戏日志 Ping 和 DS 帧率曲线；离开战场后自动生成报告并等待下一场。

会话和报告保存在 `%LOCALAPPDATA%\NetDog\sessions`。启动器、无窗口壳进程、EOS Overlay 和 Crash Reporter 会被忽略。

“删除本地监控数据”会先请求确认，并且仅删除该目录下由自动监控生成的 `netdog-*.ndog`、`netdog-*.html` 及其 SQLite 临时文件；其他文件和子目录不会被删除。录制期间按钮会自动禁用，防止破坏正在写入的会话。

DS 帧率图表使用 Microsoft Edge WebView2。默认打开不含凭证的 Eagle/Grafana 面板；若测试环境需要临时签名 URL，可在启动 NetDog 前设置 `NETDOG_DS_FRAMERATE_URL`。值应为不含 `var-udp` 的面板 URL，NetDog 会自动追加当前 DS endpoint。不要把短期 token 写入源码、脚本或提交到仓库；正式发布应由受控代理或可轮换的只读身份提供访问。

玩家流程不需要修改 UE、不需要 DS 进程、不需要开放额外 UDP 端口，也不需要管理员权限。若目标屏蔽 ICMP，界面会显示“无响应”，但仍会保留游戏日志 Ping、网络警告和本机网络状态；不会把无样本误报成 0% 丢包。

下面的 `serve` / `probe` / `record` 是可选的独立 UDP 实验工具，仅供开发环境做受控端到端测试；玩家双击流程不会调用它们。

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

`--quiet` 只隐藏成功结束时的终端摘要，错误仍会输出。也可以同时指定 `--parent-pid` 和 `--duration-secs`，此时父进程退出或时长到期，任一条件先发生就停止记录。日常使用不需要手工查 PID，双击启动界面即可自动完成进程联动。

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
- 界面“近 60 次 ICMP 丢包”：只使用最近 60 个已完成的 ICMP Echo，未收到 Echo Reply 计为无响应；尚无样本时显示 `--`。
- 游戏日志 Ping：来自 `TS.Default: ping value: N`，Mistfall Hunter 当前约每分钟输出一次；报告单独显示其均值和样本数。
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

Windows 发布文件位于 `target/release/netdog.exe`。启动界面、系统指标采集和端到端流程以 Windows x64 为验证目标；其他平台的 `serve` / `probe` 可从源码构建，但 GUI 与系统指标能力不应视为已验证。

## 无侵入与数据边界

- 不使用 UE 插件
- 不注入或读取游戏进程内存
- 不安装 Npcap、WinDivert 或内核驱动
- 客户端不要求管理员权限，不创建系统服务
- 不抓包，不记录游戏 UDP 正文
- 只解析游戏日志中的 `LoadMap`、`ping value` 和已知网络警告；不保存原始日志、玩家 ID 或 token
- 不上传游戏日志或本地报告；`.ndog` 和 HTML 均保存在本地。启用 DS 帧率图表时，WebView2 会向配置的监控站点发送当前 DS endpoint 作为查询变量
- 指定 PID 时只读取进程是否存活及其本地 UDP 绑定端点

`.ndog` 会包含测试时间、测量目标 IP、游戏 DS endpoint、ICMP 样本、游戏日志 Ping/网络警告、可选的父进程 PID、本地 UDP 绑定地址以及路由网卡名称/索引/计数。玩家 ID、Match ID、Level ID、地图名和原始日志行只用于本机实时界面，不写入 `.ndog` 或 HTML。对外分享文件前仍请按团队的数据管理要求处理。

## 当前已知边界

- ICMP 衡量客户端到 DS 主机的 Echo 往返，不能替代 UE 游戏 UDP 包级遥测；被屏蔽时也不能据此断定游戏链路中断。
- Windows UDP 端口表只提供本地绑定端点，不提供指定游戏流的远端、流量、RTT、抖动或真实丢包。
- `.ndog` 当前不做环形覆盖、大小上限或自动轮转，长时间记录会持续增长。
- 当前有轻量启动界面和自动 PID 发现，但没有托盘、云上传、自动更新或安装程序。
- DS 帧率曲线依赖玩家机器可访问监控内网、具备有效的只读身份，并已安装 WebView2 Runtime；图表失败不会中断网络记录。
- 自动发现面向 UE Windows Shipping 客户端：进程名需以 `-Win64-Shipping.exe` 结尾，并且拥有可见的顶层窗口。
- 自动 DS 发现依赖 UE 日志包含 `LogLoad: LoadMap: IP:端口/Game/...`；格式变化时需要更新解析器。
- 日志中的端口是游戏端口；玩家启动流程只使用其中的 IP 做 ICMP，不会向游戏 UDP 端口发送额外数据。
- 如果多款符合条件的 UE 游戏同时运行，会选择 PID 最大的候选；当前界面不提供手工选择。
- `record` 拒绝覆盖已有 `.ndog`，但 `report` 会覆盖同名 HTML；需要保留旧报告时请换一个 `--output` 路径。
- `report` 拒绝把 HTML 输出到与输入 `.ndog` 相同的路径，避免覆盖原始会话文件。
- 可选 UDP `serve` / `probe` 模式中，服务重启或 Cookie 失效后，客户端会在连续 3 次超时后提前重新握手。
- 强制结束进程或断电可能留下 `.ndog-wal` / `.ndog-shm` 辅助文件；搬运未正常结束的会话时应连同它们一起保留。
- ICMP 无响应可能来自真实网络中断，也可能只是目标或中间设备屏蔽/限速 ICMP，报告无法单独判定根因。

完整测试步骤见 [`docs/testing-guide.md`](docs/testing-guide.md)，协议细节见 [`docs/protocol-v1.md`](docs/protocol-v1.md)。
