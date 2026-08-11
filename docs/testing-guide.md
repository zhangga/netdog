# NetDog MVP 测试指南

本文面向 QA、网络运维和游戏开发人员，用于验证 NetDog 的第一版可测试 MVP。测试分为 DS 端独立 UDP Probe 和 Windows 客户端记录器两部分，不需要修改 UE 工程。

## 1. 测试前准备

准备以下内容：

- 一台能够运行 `netdog.exe serve` 的 DS 或与 DS 同机的测试主机
- 一台 Windows x64 游戏客户端或测试机
- 客户端能够通过 UDP 访问 DS 的测试端口，本文使用 `39090`
- 客户端和 DS 上各一份 `netdog.exe`
- 如测试进程联动，准备游戏进程名或 PID

当前版本没有安装程序。把 `netdog.exe` 复制到单独目录即可。客户端运行 NetDog 本身不需要管理员权限；创建 DS 防火墙规则通常需要管理员或基础设施权限。

建议每次测试使用新的 `.ndog` 文件名，因为 `record` 会拒绝覆盖已存在的输出文件。

## 2. DS 端部署

在 DS 上打开 PowerShell，启动 UDP Probe：

```powershell
.\netdog.exe serve --listen 0.0.0.0:39090
```

看到类似以下输出即表示监听成功：

```text
netdog probe server listening on 0.0.0.0:39090
```

让该窗口在测试期间保持运行。生产形态可以由现有进程管理器拉起，但 MVP 本身不会安装 Windows 服务。

### Windows Server 防火墙

以管理员身份在 DS 执行：

```powershell
New-NetFirewallRule `
  -DisplayName "NetDog UDP Probe 39090" `
  -Direction Inbound `
  -Protocol UDP `
  -LocalPort 39090 `
  -Action Allow
```

如果 DS 位于云环境或机房边界之后，还需要在安全组、ACL 和外部防火墙中允许测试客户端来源访问 UDP `39090`。只开放实际使用的 Probe 端口和必要来源范围。

可用以下命令确认本机监听：

```powershell
Get-NetUDPEndpoint -LocalPort 39090
```

## 3. 客户端连通性预检

将示例地址替换为 DS 的实际 IP。当前 `--target` 直接解析 `IP:PORT`，不解析 DNS 主机名；IPv6 使用 `[地址]:端口` 形式。

```powershell
.\netdog.exe probe `
  --target 203.0.113.10:39090 `
  --count 10 `
  --interval-ms 1000 `
  --timeout-ms 3000
```

正常输出示例：

```text
sent=10 received=10 lost=0 late=0 loss=0.000000 rtt_samples=10 mean_rtt=12.345
```

需要脚本处理时添加 `--json`：

```powershell
.\netdog.exe probe --target 203.0.113.10:39090 --count 10 --json
```

如果没有回复，依次检查 DS 进程、监听地址、UDP 端口、云安全组/ACL、NAT 和客户端到 DS 的路由。ICMP Ping 成功不代表 UDP `39090` 已放行。

## 4. 按固定时长记录

这是最简单的功能验收方式：

```powershell
.\netdog.exe record `
  --target 203.0.113.10:39090 `
  --output .\duration-test.ndog `
  --duration-secs 60
```

默认每 `1000 ms` 发送一次 Probe，超时阈值为 `3000 ms`，高延迟阈值为 `150 ms`。需要调整时：

```powershell
.\netdog.exe record `
  --target 203.0.113.10:39090 `
  --output .\custom-test.ndog `
  --duration-secs 300 `
  --interval-ms 500 `
  --timeout-ms 2000 `
  --high-latency-ms 100
```

`--interval-ms` 和 `--timeout-ms` 必须大于 `0`。过短间隔会增加 Probe 流量、文件写入和服务端负担，常规测试建议保留默认 `1000 ms`。

需要提前结束手工测试时可按 `Ctrl+C`。NetDog 会停止新 Probe、把在途 Probe 标为 `incomplete`、完成数据库收尾并记录 `session_cancelled`；直接结束进程或断电不属于优雅结束。

## 5. 跟随游戏 PID 记录

查找游戏进程：

```powershell
Get-Process | Where-Object ProcessName -Like "*YourGame*" |
  Select-Object Id, ProcessName, StartTime
```

把确认后的 PID 传给 NetDog：

```powershell
.\netdog.exe record `
  --target 203.0.113.10:39090 `
  --output .\game-test.ndog `
  --parent-pid 12345 `
  --quiet
```

游戏进程退出后，NetDog 自动完成会话并退出。`--quiet` 只隐藏成功结束摘要，错误仍会写到终端。

也可以增加最长保护时长：

```powershell
.\netdog.exe record `
  --target 203.0.113.10:39090 `
  --output .\game-test-capped.ndog `
  --parent-pid 12345 `
  --duration-secs 7200
```

两种停止条件同时存在时，任何一个先满足都会结束记录。`--duration-secs` 与 `--parent-pid` 至少提供一个；传入不存在或已经退出的 PID 会立即报错。

指定 PID 后，Windows 端还会记录该进程的本地 UDP 绑定端点变化。它不会读取进程内存，也无法从 UDP 端口表得到远端游戏服务器或逐连接流量。

## 6. 查看和生成报告

查看摘要：

```powershell
.\netdog.exe inspect --input .\game-test.ndog
```

机器可读摘要：

```powershell
.\netdog.exe inspect --input .\game-test.ndog --json
```

示例中，`sample_count` 只统计已经完成分类的样本，`incomplete_count` 另列：

```json
{"session_id":"example-session","status":"completed","probe_target":"203.0.113.10:39090","sample_count":58,"reply_count":57,"timeout_count":1,"late_count":0,"incomplete_count":2,"probe_loss_ratio":0.017241,"event_count":2}
```

生成默认同名报告 `game-test.html`：

```powershell
.\netdog.exe report --input .\game-test.ndog
```

指定报告路径：

```powershell
New-Item -ItemType Directory -Force .\reports
.\netdog.exe report `
  --input .\game-test.ndog `
  --output .\reports\game-test.html
```

用默认浏览器打开：

```powershell
Start-Process .\game-test.html
```

HTML 是自包含单文件，不依赖网络资源。报告中的 Probe 明细表显示最近 200 条样本，完整数据仍保存在 `.ndog` 中。
`report` 会覆盖已经存在的同名 HTML；需要保留旧报告时请指定新的 `--output` 路径。

## 7. 字段和事件解释

### 会话摘要

- `status=completed`：NetDog 正常完成并关闭会话。
- `status=recording`：会话没有执行正常收尾，常见于进程被强制终止；现有数据可能仍可读取。
- `sample_count`：已经完成 `reply` / `timeout` / `late` 分类的 Probe 样本数，不含 `incomplete`。
- `reply_count`：超时前收到回复的样本数。
- `timeout_count`：Deadline 前没有回复的样本数。
- `late_count`：超时判定之后才收到回复的样本数。
- `incomplete_count`：会话停止时仍在等待、尚未完成 `reply` / `timeout` / `late` 分类的 Probe 数量，单独列出，不进入 `sample_count` 和丢失率。
- `probe_loss_ratio`：`(timeout_count + late_count) / sample_count`，分母只含已完成分类的样本。

Probe 丢失只说明 NetDog 的独立往返事务失败，不等同于 UE 游戏包丢失，也不能区分上行、下行、DS 调度、限流或防火墙问题。
正常按时长到期或父进程退出时，尾部可能存在 `incomplete`；这只表示记录停止前还来不及完成分类，不能当作超时或丢包，也不会触发健康异常事件。数量会受 Probe 间隔、超时和停止时刻影响；HTML 摘要会以 “Incomplete at stop” 单独展示。

### 事件

- `session_started` / `session_stopped`：会话开始或按时长正常停止。
- `session_cancelled`：用户按 `Ctrl+C` 后完成了正常收尾。
- `parent_exited`：指定父进程退出导致停止。
- `outage_started`：连续 3 个失败样本后确认中断。
- `outage_recovered`：中断后首次成功样本确认恢复。
- `high_latency_started`：连续 3 个成功样本 RTT 超过阈值。
- `high_latency_recovered`：高延迟后连续 3 个正常 RTT 样本。
- `udp_endpoints_changed`：指定 PID 的本地 UDP 绑定端点快照；首次成功采集会写一条初始快照，之后仅在集合变化时写入。
- `platform_probe_error`：目标路由网卡快照采集失败；相同会话只记录首个此类错误。当前 PID UDP 端点枚举失败不会产生此事件。
- `probe_transport_error`：Probe 套接字或握手等传输层操作失败，记录器会尝试重建会话。

### 路由网卡

网卡名称、状态、链路速率、字节、错误和丢弃计数来自操作系统对目标地址的路由选择。这些计数覆盖整张网卡，可能包含下载、语音、浏览器等其他流量，不能当作游戏进程流量。

## 8. 推荐故障场景

每个场景使用新的输出文件，避免覆盖错误。

### 场景 A：正常基线

1. 保持 DS Probe 运行。
2. 客户端记录至少 60 秒。
3. 期望：`status=completed`，大多数已分类样本为 `reply`，报告存在 RTT 曲线和路由网卡信息。尾部出现 `incomplete` 属于正常停止行为，不应计入 Probe loss。

### 场景 B：Probe 中断与恢复

1. 保持 DS Probe 运行，在客户端启动一段 70 秒记录：

   ```powershell
   .\netdog.exe record `
     --target 203.0.113.10:39090 `
     --output .\outage-test.ndog `
     --duration-secs 70
   ```

2. 记录开始约 10 秒后，在 DS 按 `Ctrl+C` 停止 `serve`，保持约 10 秒。
3. 在 DS 的相同地址和端口重新执行 `serve`。
4. 不要在客户端按 `Ctrl+C`，让 70 秒记录自行正常结束。服务端重启会更换 Cookie；客户端在连续 3 次超时后会提前发起新握手，正常周期刷新间隔为 20 秒。
5. 生成并打开场景报告：

   ```powershell
   .\netdog.exe report --input .\outage-test.ndog
   Start-Process .\outage-test.html
   ```

6. 期望：报告出现超时和 `outage_started`；重新握手并收到成功回复后出现 `outage_recovered`。`inspect` 只显示事件总数，具体事件种类应在 HTML 的 Events 表中确认。

### 场景 C：父进程退出

可用记事本代替游戏做隔离测试：

```powershell
$testProcess = Start-Process notepad.exe -PassThru
$testProcess.Id
```

在另一个 PowerShell 窗口用该 PID 运行 `record --parent-pid <PID>`，然后关闭记事本。

```powershell
.\netdog.exe record `
  --target 203.0.113.10:39090 `
  --output .\parent-exit-test.ndog `
  --parent-pid 12345
```

NetDog 自动退出后查看结果：

```powershell
.\netdog.exe inspect --input .\parent-exit-test.ndog
.\netdog.exe report --input .\parent-exit-test.ndog
Start-Process .\parent-exit-test.html
```

期望：NetDog 自动退出，`inspect` 显示 `status=completed`。再运行 `report` 并在 HTML 的 Events 表中确认 `parent_exited`；`inspect` 本身只显示事件总数。

### 场景 D：高延迟阈值事件

在隔离测试环境可临时把阈值设得低于实际 RTT：

```powershell
.\netdog.exe record `
  --target 203.0.113.10:39090 `
  --output .\latency-event-test.ndog `
  --duration-secs 30 `
  --high-latency-ms 1
```

如果连续 3 个成功 RTT 都高于 `1 ms`，应出现 `high_latency_started`。若本地链路 RTT 不超过该阈值，可使用团队现有的隔离网络仿真环境；NetDog 不会安装或修改系统网络整形组件。

记录自行结束后生成并打开报告，在 HTML 的 Events 表中确认事件：

```powershell
.\netdog.exe report --input .\latency-event-test.ndog
Start-Process .\latency-event-test.html
```

### 场景 E：无效输入与防覆盖

验证以下操作应失败并返回非零退出码：

- `record` 同时缺少 `--duration-secs` 和 `--parent-pid`
- `record --interval-ms 0` 或 `--timeout-ms 0`
- `probe --count 0`、`--interval-ms 0`，或 `--count` 超过 100,000
- `record` 输出路径已经存在
- `record --parent-pid` 指向已经退出的进程
- `inspect` 或 `report` 输入不是有效 `.ndog` 文件
- `report --input .\session.ndog --output .\session.ndog`，输入与输出解析为同一路径

## 9. 验收检查表

- [ ] DS Probe 能在指定 UDP 端口启动
- [ ] 客户端 `probe` 能得到可解释的结果
- [ ] 固定时长记录能正常结束并产生 `.ndog`
- [ ] PID 记录能随测试进程退出
- [ ] `inspect` 文本和 JSON 模式均可读取会话
- [ ] `incomplete_count` 与超时/迟到分开显示，且不抬高 `probe_loss_ratio`
- [ ] `report` 能生成并离线打开 HTML
- [ ] 中断/恢复场景能留下超时与健康事件
- [ ] 路由网卡信息被标明为整张网卡指标
- [ ] 测试结束后没有遗留 `netdog.exe serve` 或 `record` 进程

## 10. 清理与卸载

NetDog 客户端不安装服务、驱动或注册表项。完成测试后：

1. 在 DS 的 `serve` 窗口按 `Ctrl+C`。
2. 删除客户端和 DS 上复制的 `netdog.exe`。
3. 按需归档或删除 `.ndog`、`.ndog-wal`、`.ndog-shm` 和 `.html` 文件。
4. 如不再使用端口，以管理员身份删除 Windows 防火墙规则：

```powershell
Remove-NetFirewallRule -DisplayName "NetDog UDP Probe 39090"
```

如果在云安全组、ACL 或外部防火墙中添加过规则，也应从相应平台撤销。

## 11. 无侵入说明与已知边界

NetDog 客户端不使用 UE 插件，不注入游戏，不读取游戏内存，不抓包，不安装 Npcap/WinDivert/驱动，不要求管理员权限，也不会上传记录。

测试人员仍需了解以下边界：

- Probe 测量的是到独立 UDP 端点的链路，不是 UE 游戏流的真实包级统计。
- 指定 PID 只用于生命周期联动和读取本地 UDP 绑定端点。
- 路由网卡计数属于整张网卡，不属于某个游戏或连接。
- `.ndog` 当前没有环形覆盖、自动轮转或大小上限，长时间记录会持续增长。
- 当前没有 GUI、托盘、自动 PID 发现、Launcher 接入、云上传和报告自动打开。
- `record` 不覆盖已有 `.ndog`，但 `report` 会覆盖同名 HTML。
- 当前系统指标和完整流程以 Windows x64 为验证目标。
- 异常终止时应连同 `.ndog-wal` / `.ndog-shm` 一起保留；正常 `completed` 会话通常只需 `.ndog`。
- `.ndog` 包含时间、目标地址、可选 PID、本地绑定地址和网卡标识/计数；HTML 会展示会话标识、目标、网卡概览、事件明细和部分 Probe 样本。对外分享任一种文件前都应遵守项目的数据管理要求。

协议与安全限制详见 [`protocol-v1.md`](protocol-v1.md)。
