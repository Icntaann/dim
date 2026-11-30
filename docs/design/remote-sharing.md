# 远程共享：连接方式、身份与凭据（设计）

提案 · [#2363](https://github.com/arcships/dim/issues/2363) · [#2364](https://github.com/arcships/dim/issues/2364) · 迁移 [#2367](https://github.com/arcships/dim/issues/2367) · 父项 [#2356](https://github.com/arcships/dim/issues/2356) · 交付 [#2275](https://github.com/arcships/dim/issues/2275)

本文件定义远程共享的产品形态与架构：连接方式如何由 rutis-network 的链路插件拥有、Dim 的身份与凭据放在哪一层、跨网络的路径如何归并到同一台电脑。业务面（`terminalTransport`、会话目录、UI leaf）分别归 #2275、#2276 和 [Tui.md](plugins/Tui.md#36-ui-registry-and-ui-leaves)。

## 1. 目标与范围

- 连接方式可扩展：局域网、Tailscale，以及以后 RCP、SSH、gRPC、libp2p、WebRTC、Cloudflare 等现成链路。
- 一台电脑无论从哪条路径连进来都是同一台；发现不到时可以手动添加。
- 凭据只有一份：共享 Token 在所有连接方式上通用。

本文件不涉及 App Server 的业务方法与会话目录（#2275/#2276 拥有）。#2369 的受限执行端不使用共享行；若将来复用这套传输，限制范围由该设计自己定义。

## 2. 现状

| 事实 | 位置 |
| --- | --- |
| 共享进程能以 rutis 宿主运行，已注册 `mdns.Plugin`、`tcp.Dial`、`tcp.Listen`；mDNS 发现就走这条路 | `runtime/native-sharing/main.go:44`、`discovery.go` |
| 但 `serve` 自己 `net.Listen` + 自己 TLS + 自己校验 secret，`link/tcp` 只用了分帧 | `server.go:117`、`link.go:62` |
| `tunnel` 自己拨号，不挂 `link-tcp-dial` | `client.go:231` |
| 没有 `rutis/sessions` 的提供者，`link-*-listen` 行没有消费者 | 同文件 |
| `status` 是平铺地址；发现只走局域网 mDNS，跳过点对点网卡 | `server.go:21`、`discovery.go:61` |
| Token = `DIM1-` + base32(20B pin) + `-` + base32(24B secret)，77 字符 | `identity.go:49` |

Tailscale 目前能连，只是因为监听在所有网卡上、tailnet IP 恰好是其中一块。

## 3. 产品设计

### 3.1 共享端：设置 → 远程访问

每种连接方式一行，行上是这一种方式的状态和入口，不是地址列表。

```text
+-- 设置 / 远程访问  [本机 办公台式机] --------------+
| > [x] 允许其他电脑连接本机                         |
|   电脑名称      办公台式机                         |
|   局域网        192.168.1.42:7443      ›           |
|   Tailscale     office-pc              ›           |
|   共享 Token    DEMO-7M4K-9Q2F-W8TR    ›           |
|   [重置 Token...]                                  |
+---------------------------------------------------+
```

- 状态三种：可用、需要配置、不可用（带原因，例如 Tailscale 未登录）。不可用不隐藏，否则用户不知道该怎么修。
- 进入一行是这种方式自己的配置：局域网填端口和绑定地址；Tailscale 选后端（系统 tailscaled / 内嵌节点）与允许的节点或标签。
- 开关是「所有已配置的方式一起开始服务」，不是逐方式开关。
- Token 单独一行，独占页面，分词显示（#2362 已实现）。

### 3.2 使用端：选择电脑

一台电脑一行，标明它有哪些连接方式：

```text
+-- 选择电脑 ----------------------------------------+
|   MacBook          本机 / 当前                     |
| > 办公台式机       局域网 / Tailscale   需要 Token |
|   按连接方式添加...                                |
+---------------------------------------------------+
```

### 3.3 连接方式页

同一台电脑有多条路径时，回车进入这一页；只有一条时直接连。

```text
+-- 办公台式机 / 连接方式 ---------------------------+
| > 局域网        192.168.1.42:7443    上次使用       |
|   Tailscale     office-pc                           |
+---------------------------------------------------+
```

### 3.4 添加、合并与切换

- **自动发现**：由具备发现能力的连接方式提供（局域网 mDNS、Tailscale 的 tailnet 发现）。
- **手动添加**：先选连接方式，再填该方式要求的入口（局域网地址；Tailscale 的 MagicDNS 名或 IP）。手动与自动发现的条目进同一张表。
- **合并**：未验证的候选只按「方式 + 入口」区分，不按名字合并；第一次连接验证通过后按设备身份合并，这台电脑的所有路径归到一行。
- **切换**：连接顺序为上次成功的方式 → 其余方式。手动选择会被记住。换方式是同一台电脑的重连，保留会话、目录和草稿；断线时提示可重连或返回本机。

三条约束优先于上面的便利：

- **验证先于合并、选择与复用**：一条路径要加入已知设备、被自动选中或复用已存凭据，必须在本条连接上证明同一个实例身份（公钥指纹，即 pin）。`Hello` 里的声明、tailnet 成员身份、同名设备、另一条连接上的证明都不算证明。
- **先验证再交凭据**：已存的 secret 只在对端于本条连接上通过 Dim 身份证明之后，以受这条连接 transcript 保护的形式提交；证书校验只是使用证书的链路的额外一道闸门。未验证的目的地不发送任何形式的 secret。
- **授权之前只有注册流量**：未验证、指纹不匹配或已撤销的设备拿不到任何业务流，回退路径也不例外。

## 4. 架构设计

### 4.1 共享进程 = rutis 宿主，连接方式 = 链路行

```text
dim-sharing（本机共享进程）
  rutis 宿主
    ├─ 行：lan        → link/tcp（listen）
    ├─ 行：tailscale  → link/tailscale（listen）
    └─ 以后：rcp / ssh / grpc / libp2p / webrtc / cloudflared
  rutis/sessions 的提供者 = Dim 会话入口
    └─ 每条被链路放行的连接 → Dim 身份与授权 → 桥接到目标 daemon
```

- 连接方式清单就是当前挂载的行；新增方式 = 新增一行插件与它的配置，`server.go`/`client.go` 不写按类型分支。
- 方式状态 = 该行的加载结果，失败原因用插件给的错误码（`tailscaled-unavailable`、`tailnet-not-ready`、`node-key-expired` 等）。
- 方式配置 = 该行插件的 schema，Dim 只填用户输入和从身份派生的值。
- 发现能力由插件提供；没有发现能力的方式只能手动添加。

### 4.2 连接安全在链路层，Dim 证明身份并授权

链路负责到达、加密和网络准入；Dim 负责证明「我是哪台实例」并判断授权。Dim 不重做加密，也不依赖链路有没有证书。

- **链路**：用适配器自己的机制做加密与网络准入——`link/tailscale` 用 WireGuard + tailnet 节点身份，`link/tcp` 用双向 mTLS，`link/websocket` 用 `wss` + `tokenFile`。
- **Dim 身份证明（每条连接一次）**：客户端为这条连接生成新的 nonce 与临时密钥并发送；服务端返回实例公钥、自己的临时密钥，以及用实例密钥对整段 transcript（客户端 nonce、双方临时密钥、实例公钥、链路提供的 channel binding）的签名。客户端先核对公钥指纹等于 pin、签名确实覆盖了自己刚生成的 nonce 与临时密钥，然后才用这段 transcript（或由双方临时密钥派生的密钥）保护 secret。secret 不发明文。
- **证明只对签发它的那条连接有效**：nonce、临时密钥与 channel binding 都是这条连接独有的；把另一条连接上的签名转发过来、或不带本条连接的 secret 证明，均不授予信任，也无法用于另一条连接。
- 这条证明与链路无关：mTLS 链路上证书是额外一道闸门，Tailscale 没有证书也照样用同一条证明；将来任何链路只要能把字节送到，证明方式不变。`Hello` 的 id 必须等于该公钥指纹，不一致即拒绝。
- **首次连接**：客户端只有 token（pin + secret）、没有证书，也照样先验签名、再提交受 transcript 保护的 secret；Dim 确认后才签发客户端证书（给使用证书的链路）并授权。
- **授权之前只有注册流量**：身份证明未通过、指纹不匹配或已撤销的设备，拿不到任何业务流，回退路径也一样。
- **业务流**：链路准入 + Dim 身份证明 + 授权都通过后，Dim 用 `tcp.Open` 在**同一条已认证的关联**上复用业务流。认证、secret 提交和之后的每条业务流必须落在同一个已认证、已授权的 Dim 对端上；一条链路如果会把业务流单独路由到别处，必须保证每条流到同一已认证对端，或每条流各自完成等价的 Dim 证明，否则不能承载业务流。

### 4.3 两层职责

| 事情 | 谁负责 | 说明 |
| --- | --- | --- |
| 到达对端 | 链路 | 拨号、监听、重连 |
| 传输加密 | 链路 | 必须有；没有加密的链路不合格 |
| 网络准入 | 链路 | mTLS、tailnet 标签、tokenFile；是额外闸门 |
| 这是哪台 Dim | Dim | 每条连接一次的签名 + pin 校验；另一条连接上的证明无效；`Hello` id 必须与之一致 |
| 有没有授权 | Dim | token secret；决定能不能注册，重置即全部失效 |
| 身份材料 | Dim | 实例密钥、服务器证书、客户端证书 CA；运行时注入链路配置 |
| 业务流复用 | Dim | `tcp.Open` |

边界一句话：**链路回答「这条网络连接能不能建立」，Dim 回答「这是不是那台实例、有没有被授权」。** 身份证明必须由 Dim 自己完成，链路的证书或 tailnet 身份只是额外闸门，不能代替它。

### 4.4 连接方式的准入规则

一条链路要能承载 Dim 的连接方式，必须同时满足：**加密 + 网络准入 + 能把字节送到**。Dim 的身份证明与授权在链路之间保持不变。

| 插件 | 传输 | 用途 |
| --- | --- | --- |
| `link/tailscale` | tailnet，WireGuard 加密，`allowPeer`/`allowTag` | Tailscale 方式的主路径；不需要证书，身份由 Dim 签名证明 |
| `link/tcp` | 双向 mTLS | 局域网方式的主路径；首次连接需要单向认证 + 指纹校验（[rutis-network#48](https://github.com/arcships/rutis-network/issues/48)），之后可切双向 mTLS |
| `link/websocket` | `wss` + `tokenFile` | 局域网或自定义部署；服务端证书同样要在首次连接时用指纹校验（[rutis-network#48](https://github.com/arcships/rutis-network/issues/48)） |
| `link/rcp` | 中继 + 端到端加密 + 凭据文件 | 跨 NAT 的远程方式，自带加密与凭据 |
| `link/libp2p`、`link/ssh`、`link/grpc`、`link/cloudflared` | 各自传输与认证 | 按需接入，同样要满足加密 + 准入 + 字节流 |

不使用明文 `ws`：链路必须自己提供加密，不能把安全寄托在 Dim 再套一层。任何链路都不因「能连上」或「证书对得上」就自动进入自动选择：还需 4.2 的 Dim 身份证明通过。

### 4.5 使用端

使用端同样是 rutis 宿主：挂一条拨号行（`link-tailscale`、`link/tcp`、`link-rcp` 的 dial），链路准入与 Dim 身份证明都通过、授权完成后，才把业务流转给本机 TUI/CLI。

- 拨号配置来自设备记录：方式 + 入口；证书材料从本机凭据库取（注册时获得）。
- 一条路径只有在独立证明同一实例身份后，才能加入已知设备、参与自动回退或复用已存 secret。
- 一种方式失败按顺序换下一种；成功的方式写回 `preferred`。
- 断线重连沿用同一方式与入口；入口失效时先回退同方式的其他入口，再换方式。

## 5. 数据与配置

### 5.1 服务端 `status`

```json
{
  "name": "office-pc",
  "enabled": true,
  "types": [
    { "id": "lan", "state": "ready", "routes": ["192.168.1.42:7443"],
      "config": { "port": 7443 } },
    { "id": "tailscale", "state": "unavailable", "error": "tailscaled-unavailable",
      "routes": [] }
  ]
}
```

`endpoint` 的含义由 `type` 定义：局域网是 `host:port`，Tailscale 是 MagicDNS 名或 tailnet IP。`config` 只含用户可见配置；私钥与证书材料不进 `status`。

Token 例外地保留在 `status` 里，因为本机面板要显示和照抄它：`status` 是本机进程之间的一次调用（`dimcode share status`），不经网络、不进日志；发现结果、`Hello`、链路元数据 等任何对端可见的输出都不包含 token。

### 5.2 发现结果（候选）

```json
{ "name": "office-pc",
  "routes": [{ "type": "lan", "endpoint": "192.168.1.42:7443" },
             { "type": "tailscale", "endpoint": "office-pc" }],
  "verified": false }
```

### 5.3 客户端 `known.json` v2

```json
{ "version": 2,
  "devices": {
    "<pinB32>": { "name": "office-pc", "token": "DIM1-…",
                  "routes": [{ "type": "lan", "endpoint": "192.168.1.42:7443" },
                             { "type": "tailscale", "endpoint": "office-pc" }],
                  "preferred": "tailscale" } },
  "manual": [{ "type": "tailscale", "endpoint": "office-pc", "name": "办公台式机" }] }
```

无 `version` 的文件按 v1 读入：`routes` 视为 `lan`，`preferred` 为空。

v1 记录的信任绑定保持不变：

- 旧记录只能在验证出**原来那个 pin** 之后复用凭据；地址本身不能证明什么。
- 旧地址即使可以经 tailnet 到达，仍然是一条 legacy 的 `lan` 路由，不因为可达就改标成 `tailscale`。
- 地址与 pin 的关联缺失，或同一地址对应了不同的 pin，均不授予任何访问，不自动修复也不猜测。
- 客户端凭据（token、客户端证书与私钥）只存在私有的本地存储（`known.json` 及其目录权限），不进共享配置、不进日志。

### 5.4 材料存放

每类材料只有一个位置，各自是私有文件：

| 位置 | 内容 | 保护 |
| --- | --- | --- |
| `sharing.json`（仅本机） | 实例身份密钥、服务器证书、签发客户端证书的 CA、每种启用方式的监听配置 | 私有普通文件与私有目录（现有 `load` 已强制）；不进 `status` 的 `config`、不进日志 |
| `known.json`（仅本机） | 客户端凭据（token、客户端证书与私钥）、每台设备的入口与上次成功的方式 | 同上；不进日志 |
| 界面 | 每种方式的配置页由插件 schema 驱动；不可用时显示原因与修复建议 | 只读公开配置 |

服务端材料不是客户端凭据，但同样只在私有存储里：`sharing.json` 中的私钥不会被 `status`、发现结果或任何对端可见的输出带出。

## 6. 生命周期

- 开启共享：按配置挂载全部方式的行；某行失败只影响该方式。
- 关闭共享：卸载所有行，撤销公告，断开设链。
- 修改配置：只重载受影响的行，其他方式的现有连接不受影响。
- 重置 Token：轮换 secret；使用证书的链路同时轮换签发客户端证书的 CA。**实例身份密钥不变**，指纹不变，所以还是同一台电脑；但旧客户端证书全部作废，所有设备必须用新 Token 重新注册。
  - 所有远端业务流立即关闭，旧 Token 和旧设备证书在任何路径（包括回退）都连不上。
  - 重置瞬间正在进行的重连同样失败：它拿的是旧 secret 或旧 CA 签发的证书。
  - 已接受的任务在目标端继续运行，关闭的只是传输。
  - 只有用户显式换机或重新生成身份时指纹才变；那时所有设备需要重新配对，界面必须明说。
- 重连与稳定性归链路：心跳、判死、退避、顶替由适配器负责，并把「断开/替换」作为事件报出来；业务层的会话、草稿与重发规则不归链路。

## 7. 共享 Token

Token 是 Dim 层的凭据，由两部分组成：

- **pin**：实例公钥指纹，回答「对端是不是那台 Dim」。任何链路都用同一条证明：服务端签名挑战，客户端核对公钥指纹和签名（§4.2）。
- **secret**：持有证明，回答「有没有授权」。它决定这次连接能不能注册、能不能拿到客户端证书。

形态只影响录入方式：现状 77 字符不可抄；缩短到约 42 字符仍偏长且旧 Token 全部失效；短配对码（一次性、TTL）加 PAKE 可把录入压到可接受长度。取舍见 [#2364](https://github.com/arcships/dim/issues/2364)。

## 8. 迁移

- 共享进程改为宿主 + 行：`serve` 不再自己开 socket，`tunnel` 不再自己拨号（[#2367](https://github.com/arcships/dim/issues/2367)）。
- Tailscale 方式先落地：`link-tailscale` 自带加密与节点准入，身份由 Dim 签名证明，不依赖证书签发。
- 局域网方式等 `link/tcp` 支持单向认证 + 指纹校验（[rutis-network#48](https://github.com/arcships/rutis-network/issues/48)）后接入；在那之前保留现有实现，不用明文传输凑合。
- 业务协议不变（仍是 NDJSON 与 `tcp.Open` 的流）；`native-sharing` 与 `dimcode` 同版本发布。
- `known.json` 保留 v1 读取。

## 9. 验收

1. 共享端按方式各一行；Tailscale 不可用时给出原因，其余方式不受影响。
2. 同一台电脑通过局域网与 tailnet 都能连上，设备列表只有一行，连接方式页可选。
3. 断开当前方式后重连：自动改用另一方式，会话与草稿保留，`preferred` 更新。
4. 手动添加一种方式与入口，连上后与自动发现的那台合并为同一设备。
5. 新增一种连接方式只需加一条插件行与配置，界面自动出现该方式。
6. 首次连接在本条连接上由 Dim 身份证明（签名 + pin）加 token 完成授权，secret 以受 transcript 保护的形式提交；证书链路在注册后改用双向 mTLS，Tailscale 这类无证书链路继续用签名证明；重置 Token 后旧证书与旧 token 全部失效。
7. 另一条路径声称同一指纹、却拿不出本条连接上的 Dim 证明，或把另一条连接上的签名转发过来：拒绝，不合并、不自动选择、不发送 secret。
8. 认证之后的每条业务流都留在同一已认证、已授权的关联上；链路若把业务流单独路由到别处且无法保证同一对端，该链路不承载业务流。
9. v1 记录里的地址可达但指纹不符：不重用凭据，不因可达而升级成其他连接方式。
10. 重置后所有远端业务流关闭，旧 Token 与旧设备证书在任何路径、包括重置瞬间的重连都连不上；已接受的任务继续。

## 10. 规则核对

- 作用域：共享状态属于本机共享进程；不写 Timeline，不新增 Dim 部件。
- 服务面：`status`/`discover` 是 `dim-sharing` 的进程协议，不是 Dim 服务面；`crates/dim-cli/src/sharing.rs` 是唯一消费者。
- 数据：连接方式、路径、设备各定义一次；Go 与 Rust 字段一一对应，不做二次归一化。
- 持久化：`known.json` 升 v2 并保留 v1 读取；`sharing.json` 增加按方式配置与实例材料（§5.4）。

## 11. 需求上升

- [rutis-network#47](https://github.com/arcships/rutis-network/issues/47)：适配器准入契约补齐宿主凭据注入、首次连接校验与准入结果上报。
- [rutis-network#48](https://github.com/arcships/rutis-network/issues/48)：`link/tcp` 支持单向认证与证书指纹校验。
- Dim 侧跟踪：[#2372](https://github.com/arcships/dim/issues/2372)。
- 打包与加载归 #2275；TUI 契约归 [Tui.md §3.6](plugins/Tui.md#36-ui-registry-and-ui-leaves)。

## 12. 分期

1. **宿主与 Dim 会话入口**：`serve`/`tunnel` 改为宿主 + 行，提供 `rutis/sessions`（#2367）。
2. **Dim 身份证明**：挑战-签名、pin 校验与 `Hello` 绑定，先在任何一条链路上跑通；这是 Tailscale 方式能上线的前提。
3. **Tailscale 方式**：`link-tailscale` 监听、拨号、tailnet 发现与准入；不需要等证书能力。
4. **局域网方式**：等 rutis-network#48 后接 `link/tcp` 的双向 mTLS 与首次注册。
5. **界面**：共享端按方式分行与配置页，使用端连接方式页与回退。
6. **Token**：按 #2364 选定的形态落地。
