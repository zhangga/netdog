# NetDog UDP Probe Protocol v1

## 目标

协议用于测量客户端到 DS 同机 Probe 服务的往返可达性、RTT 及 RTT 变化。它不解析 UE 流量，也不提供玩家身份认证。

所有报文固定为 72 字节。多字节整数采用网络字节序，禁止可变负载，服务端响应不大于请求。

| 偏移 | 长度 | 字段 |
|---:|---:|---|
| 0 | 4 | Magic：`NDOG` |
| 4 | 1 | Version：`1` |
| 5 | 1 | Type |
| 6 | 2 | Flags，v1 必须为零 |
| 8 | 16 | 随机 Session ID |
| 24 | 8 | Sequence |
| 32 | 16 | 随机 Nonce |
| 48 | 4 | Cookie Epoch |
| 52 | 16 | Cookie |
| 68 | 4 | Reserved，v1 必须为零 |

报文类型：

1. `HELLO`：请求回程 Cookie。
2. `CHALLENGE`：回显关联字段并携带 Cookie。
3. `PROBE`：递增 Sequence、随机 Nonce，并携带 Cookie。
4. `REPLY`：除 Type 外回显 Probe 字段。

服务端只响应合法 `HELLO` 和通过 Cookie 校验、限速与重放检查的 `PROBE`。其他报文静默丢弃。

## Cookie

服务端启动时从操作系统生成 32 字节随机 Secret，无需账号系统或持久化密钥。

```text
epoch = floor(server_unix_time / 30 seconds)
cookie = Trunc128(HMAC-SHA256(
  secret,
  version || source_ip_family || source_ip || source_port ||
  session_id || epoch
))
```

当前和上一个 Epoch 有效。Cookie 证明客户端能够从报文源地址接收响应，但不代表玩家身份认证。

## 安全约束

- 请求和响应均为 72 字节，应用层放大系数不超过 1。
- 每个数据报最多产生一个响应。
- Cookie 绑定来源 IP、端口和随机 Session ID。
- 默认限制全局每秒处理 200,000 个数据报、全局每秒发送 100,000 个响应、单来源 IP 每秒 128 个响应。
- 来源 IP 状态和重放缓存均有容量上限。
- 最近缓存中的重复 `(source, session_id, sequence, nonce)` 静默丢弃；这是有界的 best-effort 重放抑制，不是永久去重。
- 无效报文不逐包写日志。
- 客户端只接受配置的 Probe Endpoint，并校验 Session、Sequence 和 Nonce。
- 客户端按固定发送 Tick 工作，不因上一 Probe 超时而降低采样频率。
- 系统休眠或调试暂停造成 Tick 错过时，客户端跳过错过的 Tick，不集中补发。
- 客户端默认每 20 秒异步刷新 Cookie；连续 3 次 Probe 超时会提前触发刷新，刷新握手不进入网络质量指标。

生产部署仍应在 DS 防火墙上只开放指定 UDP Probe 端口，并根据单机玩家数调整全局限速。

## 指标定义

- RTT：客户端单调时钟的 `reply_received - probe_sent`。
- RTT 变化：`J = J + (abs(rtt[i] - rtt[i-1]) - J) / 16`。
- Timeout：Probe 在 Deadline 前没有匹配响应。
- Late：已被判定 Timeout 后才收到的响应；仍视为该次可用性失败。
- Probe 往返丢失率：`timeout / (on_time_reply + timeout)`；Pending 不进入分母。

握手耗时不进入 RTT。客户端和服务端不需要时钟同步。
