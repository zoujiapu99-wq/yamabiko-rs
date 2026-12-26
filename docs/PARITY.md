# 功能对照（当前基线）

> 2026-12-24 更新：下面的历史表格记录 0.10.0 时期的能力，**不代表当前 main**。
> 当前版本以 Android `v0.19.16`、iOS `v0.20.14` 为基础；Android 0.19.16 接入节点级 MTU/FEC/传输策略/握手方式、节点与通道热切换（旧隧道继续承载已有 TCP 流）、流量页日/周/月与直连候选/直连节省；0.19.15 另修自选/hop 端口无应答时的 15300–15307 回扫与旧 paths 快照残留。此前修复了 iOS 原始 UDP/IPv6 转发、iOS 统计字段与 probe、iOS 下载测速共享核心、DNS 异步缓存/合并、多路径后台加入与健康调度、Android TUN 写队列/调度、以及首页/节点/更新 UI。
> 仍未覆盖：iOS 应用内安装更新（现改为打开 Releases 页）、iOS 分应用代理/崩溃日志读取；TCP/TLS 传输目前经本地 TLS relay，尚未移植 TLS ClientHello 伪装。
> 核对源码：`crates/tsubasa-core/src/{names,netstack,tunnel}.rs`、`crates/yamabiko-ios/src/lib.rs`、`crates/yamabiko-android/src/lib.rs`、`flutter/yamabiko_rs/lib/{app_state,run_page,nodes_page}.dart`。

# 历史对照：trial 2.9.26 → yamabiko-rs 0.10.0

## 0.10.0：iOS（Rust core + SwiftUI + NetworkExtension）

- `crates/yamabiko-ios`：C ABI `ym_start_ex / ym_wait_ready / ym_input / ym_take / ym_stop / ym_stats / ym_logs / ym_probe_name`，复用 `NetStack`、`Tunnel`、`Conn`、lanes 与 DNS desk；NetworkExtension 的 packetFlow 由 Swift 喂包/取包。
- `ios/`：SwiftUI 应用 + `MarmotTunnel` 扩展 + XcodeGen `project.yml`；`.github/workflows/ios.yml` 在 macOS CI 编译 Rust `aarch64-apple-ios` staticlib、archive、打 unsigned IPA。
- CI run `50875990244` 成功；IPA 内 `PlugIns/MarmotTunnel.appex` 存在，主二进制 arm64，Rust 符号已链入。
- 注意：`packet-tunnel-provider` 需要带 entitlement 的签名；unsigned IPA 只能作为重签名源，免费 Apple ID 不能签 VPN 扩展。

对照基准是 trial（`mobile/trial`，Flutter + Go 内核）的页面与设置项。状态：

- ✅ 已重写并有实机验证
- ⚠️ 部分实现（差异写在各行备注里）
- ❌ 未做（大多数卡在 Rust 核心还缺的能力上，见「核心缺项」）

## 0.4.1 新增

- 流量页重做：今日直连/隧道环、近 7 天柱状账本、24 小时时段分布、速度渐变折线；`traffic_hours` 按小时持久化（保留 14 天）。
- 多路径轨道显示每路 ↓/↑ 字节；核心 `paths_json` 增 `tx_bytes` / `rx_bytes`。
- 合并 PR #4/#5：自定义规则集关闭的条目仍留在列表并可重开（详情页可刷新）；快捷设置磁贴停止 VPN 并收起通知栏。

## 仪表盘（run_page）

| 功能 | 状态 | 备注 |
|---|---|---|
| 状态卡片：状态 pill / 旗帜+主机 / 质量 chip / 圆形开关 / 运行时长 / 节点 | ✅ | 质量来自流层 RTT（≤80 优秀 / ≤150 良好 / ≤250 普通 / 更差） |
| 切换节点时的「正在切换到…」banner | ⚠️ | v0.6.0：改节点时服务线程重启 Rust 核心并复用同一 TUN/VpnService，不再拆掉 VPN 接口；旧 TCP 流仍重置（不是流级迁移） |
| 发现新版本 banner（点击更新） | ✅ | v0.4.0：启动时静默查 GitHub Release，落后则在仪表盘顶部显示「发现新版本」卡，点击打开 Release 页 |
| 无节点卡片 | ✅ | 点卡片跳到代理 tab |
| 错误卡片 + 查看核心日志 | ✅ | |
| 网络速度卡片（↑/↓ 速率、累计、60 s 折线） | ✅ | 来自 TUN 字节计数，0.5 s 采样 |
| 节点测速卡片（经隧道下载 10 MB、首字节 ms） | ✅ | Rust `fetch.rs`：`Conn.open` → HTTP/1.1 GET `http://speed.cloudflare.com/__down?bytes=10MiB`（无 TLS，走 80），TTFB 自 dial 起算，速率 = 字节×8 / 总时长 |
| 出站模式卡片（规则模式 / 全局模式） | ✅ | `_OutboundCard` + `SplitControl`；切换 → `setSplit` 存盘 → 已连接时 `restart()`（断开再连，同一 VPN 权限） |
| 配置卡片（节点名、地址、已激活） | ❌ | 未放；主机/节点名已在状态卡片 |
| 链路详情折叠行（summary、展开） | ✅ | summary = `<rtt> ms · 质量 X` |
| 链路详情 · 4 格（当前延迟 / 传输通道 / 累计下行 / 累计上行） | ✅ | 传输通道固定 `UDP+BBR`，没有 PMTU 数 |
| 抗丢包成效（公网丢包 / FEC 补回 / 应用层残余 / 等级+分数+抖动） | ✅ | 用核心 `loss` / `rebuilt` / `sent_packets` / `lost` / `srtt` / `min_rtt` 计算；核心没有按跳的丢包，也没有 delivered 包计数（以 `sent−lost` 近似），数值与 trial 不会逐位相同 |
| 多路径轨道卡片 | ✅ | v0.3.4：新节点默认 `paths=4`，`Tunnel::connect_look_paths` 开 N 条 UDP 路径，`paths_json` 每路径 RTT/丢包/收发；卡片按配置数补齐缺失轨道（「未建立」），不再只显示一条 |

## 流量页

| 功能 | 状态 | 备注 |
|---|---|---|
| 本次会话：字节（TUN 入/出）、实时速度折线、去向构成（STREAM / 裸 IP DATA / TUN 包 / TCP 流 / IPv6 拦截） | ✅ | `traffic_page.dart`（trial 没有这一页，是 Rust 版的会话视图） |
| 今日 / 近 7 天 / 近 30 天 账本、直连/合计分类 | ✅ | v0.2.5：AppState 按 0.5 s 计数差累计到 `traffic_days`（SharedPreferences，保留 60 天），流量页「流量账本」卡显示今日 / 近 7 天 / 近 30 天 ↓↑ 与直连字节；没有时段分布 / 按天柱状图 |
| 域名排行 / 应用排行 / 直连候选 / 直连节省 | ⚠️ | 域名排行：今日按域名持久排行（`host_ledger`，重启/跨小时保留当天）。应用排行（0.5.0）：Rust 核心按流归属累计应用字节，Android `ConnectivityManager.getConnectionOwnerUid` 标注应用，Flutter 今日 `app_ledger` 持久化；流量页排行卡可在域名 / 应用间切换，实时连接显示应用名。统计 TCP 与 UDP/QUIC（裸 IP 仍不归属）；无直连候选 / 直连节省 |

## 分流（split_page）与通道

| 功能 | 状态 | 备注 |
|---|---|---|
| 规则模式 / 全局模式出站 | ⚠️ | v0.2.4 起规则模式 = 家乡国家（`route.domestic`，默认 cn）登记网段直连：`countries.rs`（上游 300.04 的登记表：239 国 / 180,509 条网段，二分查找）+ `direct.rs` 本机直拨 `TcpStream`，`netstack` 按流选流/直拨；全局模式 = 全部走隧道。IPv6 只分 拦截 / 经隧道（`route.ipv6`）。切换自动重连。显式域名/网段规则按后缀/精确/关键词/CIDR 在规则与全局模式都优先判定（v0.2.5）；v0.4.15 分流页有诊断用 DoH 解析（A/AAAA，NextDNS 优先），v0.10.0 起 DNS 规则台：IPv4 UDP:53 按规则直连（国内 DNS）/拦截（NXDOMAIN）/其余走隧道，含 names.probe |
| 域名规则（后缀/精确/关键词 → 直连/隧道/拦截） | ✅ | v0.2.5：规则卡可增删改（`NameRule`，保存 JSON）；核心 `rules::RuleSet` 以 HashMap 精确/后缀 + 关键词 + IPv4 CIDR 匹配；首包嗅探 TLS SNI / HTTP Host / DNS-over-TCP（无名字 600 ms 超时或非名字端口直接按地址判定），规则优先于家乡国家网段，命中 → 直连/流层/`sock.abort()` 拦截；改动已连接时自动重连 |
| 通道路由（通道→节点）、新建/删除通道 | ✅ | v0.8.0：分流页新建通道 → 选节点；规则走向可选通道；Rust 每个通道独立 Tunnel/Conn，NetStack 按 lane 分流 TCP；已验证定向到指定通道后出口按该通道生效（节点名与出口地址不写入文档） |
| 规则包（10 个列表）与更新、国内网段 | ✅ | v0.4.9 起自定义规则集（`custom_rule_sets.dart`）支持按 URL 自动拉取并作为 `@file` 注入；内置 10 列表仍按 manifest 日更，v0.9.0 记为完成 |
| 最近判定 | ✅ | v0.3.0：核心 `decisions_json` 环形缓冲 64 条，分流页卡片显示域名/地址/路由/时间 |
| 域名查询（查这个域名走哪条路） | ✅ | v0.2.5：分流页「域名查询」输入框 → JNI `nativeTryName`（手动规则 + 规则包）返回 direct/proxy/block；未命中提示按地址/家乡国家网段判定。最近判定列表带 `rule_kind`/`rule_value`/`rule_line`（规则命中解释）；规则编辑器显示重复与格式错误行号（android `nativeRulesDiag` / iOS `ym_rules_diag`） |
| 实时连接列表 | ✅ | v0.3.0：核心 `flow_json` 暴露 host/target/route/tx/rx/age，分流页卡片 |
| 按应用代理（不启用 / 仅选中 / 排除选中，搜索、清空） | ✅ | Kotlin VpnService `addAllowedApplication` / `addDisallowedApplication`；改动重连后生效 |

## 节点

| 功能 | 状态 | 备注 |
|---|---|---|
| 列表（旗帜、名称、标签、地址、选中、搜索） | ✅ | 标签固定「Chrome 握手」（核心固定 QUIC look） |
| 左滑删除 / 复制 tsubasa:// 链接 / 编辑入口 | ✅ | `toLink()` 还原 `tsubasa://密钥@主机:端口?sni=#名称` |
| 延迟探测（协议级 QUIC 握手 ms 徽标） | ✅ | v0.2.5：代理页标题栏速度按钮 → 并行 JNI `nativeProbe` → `probe::look_rtt`（同一 Chrome ClientHello，1.8 s 超时，读首包即计时并回 second flight）；每行显示 `ms` 或「超时」 |
| 添加菜单：导入链接 / 订阅链接 / 手动添加 | ✅ | |
| 导入页（tsubasa:// 解析、剪贴板粘贴、备注、host:port 预填） | ⚠️ | v0.2.3：解析 `密钥@主机:端口`、`sni`、`hop`、`paths`、`transport`、`obfs`/`obfsPrefix`、`fec`、`tun`/`tunAddr`、`look`、`#名称`；toLink 反向写出（非默认值才写） |
| 订阅页（直接或 base64 的 tsubasa:// 列表、替换上次订阅节点、保留手添节点） | ✅ | 已用线上链接实测 |
| 节点编辑（tunAddr / mtu / obfs / obfsPrefix / paths / transport / hop / hopInterval / fec / sni / look） | ⚠️ | v0.2.3：恢复折叠「高级网络选项」—— 握手伪装（关闭/Chrome）/ 伪装协议（QUIC/TLS/关闭，look 关时）/ 传输策略（自动/UDP/TCP）/ 多路径并发 1..8 / 端口跳跃 / TLS 域名 (SNI) / 内网地址。核心生效：SNI、端口跳跃（每次连接在范围里随机选端口）、内网地址（VpnService addAddress + netstack 本地地址，nativeStart 新参；v0.2.4 起可逗号叠 IPv6 如 `10.9.2.2/24,fd09::2/64` 并加 `::/0` 路由）；look / obfs / transport / paths / fec 随节点保存。mtu / hopInterval 仍无界面 |

## 设置 / 诊断 / 设计

| 功能 | 状态 | 备注 |
|---|---|---|
| 外观与主题（自动/浅色/深色、7 调色板横排） | ✅ | |
| 分流规则入口 | ✅ | 设置 → 分流 → `split_page.dart`：出站模式、家乡国家（239 国 + 不设 + 中/代码搜索）、IPv6（拦截 / 经隧道）、规则包（10 列表更新）、域名规则（手动，4 种类型）、域名查询、直连统计；通道 v0.8.0 已接入（多节点独立 session；规则 verdict 写通道名；仅 TCP 流走通道） |
| 分应用代理入口 | ✅ | |
| 流量 · IP 归属查询（ipwho.is HTTPS） | ✅ | v0.2.5：`ip_lookup_page.dart`，输入 IP 或留空查当前出口，经 ipwho.is（HTTPS）返回国家/省市/ISP/组织/AS；v0.4.13 从明文 ip-api.com 切换，避免 Android 9+ 明文限制 |
| 运行诊断 · 诊断日志（核心环形日志、刷新、等宽可选文本） | ✅ | Rust 侧 400 行环形缓冲，JNI `nativeLogs` |
| 设计 · 设计参数（圆角/间距/字号/玻璃/模糊/阴影/恢复默认） | ✅ | 沿用 trial 设计页 |
| 版本与更新 · 检查更新（GitHub Releases） | ✅ | 发现新版本对话框有「下载更新」（DownloadManager 下载 APK，通知安装）和「打开下载页」 |
| 页脚版本 | ✅ | 跟随 `theme.dart` 的 `kAppVersion`（当前 0.2.6） |

## 核心缺项（挡住上面 ❌ 的能力）

- 通道（多出口节点）、最近判定历史、实时连接列表
- 通用上游 TCP/TLS look
- 流量账本的按小时 / 按域名 / 按应用统计（按小时、按域名已做；应用排行见 0.5.0，TCP + UDP/QUIC）
- 节点热切换的流级迁移（当前是 TUN 级快速切换）
- 应用内更新下载/安装

## 0.2.6 新增（同步上游 300.07 流层修复）

- `stripe_count`：报告按计数说「整条都在」（`got == k`）时也调 `member_in` 确认各包所载的 STREAM 字节与流结束（上游 300.07 / aborkun PR 16：漏掉这一步时，被丢失包挡住尾巴的流永远收不到 ACK，关闭后仍然留在连接里直到连接结束）
- 回归测试 `stripe_count_acknowledges_what_it_carried`（先验短计数不确认，再验满计数确认字节 + FIN + `reap` 后流被放走；去掉修复即失败）
- 上游同版的 FEC 修复分配优化（PR 17/18）在 Rust 侧块结构已预铺符号，无需照搬；线上字节不变，与 300.05/300.04/rc.3 互通

## 0.2.5 新增（续做 trial 其余能力）

- **多路径核心**：`Conn::open_paths` 为节点 paths 建 N 条 QUIC-look 流路径（同一会话 PSK，非流层多路复用）。每条维护 `PathState { id, sends, recvs, acked, rtt_ms, loss, weight }`；DATA/FRAG 帧按「丢包 <20% 的存活路径优先 + 轮询」选路（`tunnel.rs::choose_path`，两遍扫描零分配；不按 RTT 加权，文档此前描述与实现不符已更正），ACK 从对应路径回传并更新 RTT；KEEPALIVE 轮询每条路径；stats JSON 新增 `paths:[{id, latency_ms, loss, sent, recv, active}]`（`active = recv>0`）。仪表盘「多路径轨道」从 stats 的 paths 数组渲染全部轨道（活跃/待命/延迟/丢包），不再固定 1 条。
- **首包域名嗅探 + 显式规则**：`rules.rs`（RuleSet：后缀/精确/关键词/IPv4 CIDR，HashMap + 后缀标签递增匹配 + CIDR 线性）；`netstack` 在路由前缓存首包：TLS ClientHello SNI（解析 record/handshake/ext）、HTTP Host 头、DNS-over-TCP 问题名；TLS/HTTP/DNS 端口等到名字或 600 ms，其余端口按地址直接判。显式规则命中优先（直连 → `direct::dial`；隧道 → stream；拦截 → `sock.abort()`），否则落回家乡国家网段 / 全局模式。
- **规则包**：App `refreshRulesPack` 下载 manifest 与 10 份列表，按 `+.` 后缀 / 裸域精确转 `kind|value|verdict` 行，写到 `files/rules_pack.txt`（按 `@path` 传给 JNI，`collect_rules` 读入，不经过 MethodChannel；94 ms 解析 352,694 条）。分流页可手动更新；JNI 校验规则日志显示条数与解析耗时。
- **域名查询**：JNI `nativeTryName(rules, host)` 用同一 RuleSet 判手动+规则包，返回 direct/proxy/block；分流页「域名查询」卡展示。
- **流量账本**：AppState 由 stats 字节差按天累计（↑/↓/直连↑/直连↓，60 天窗口，SharedPreferences），流量页「流量账本」卡显示今日 / 近 7 天 / 近 30 天，直连字节来自 stats 的 directTx/directRx。
- **IP 归属查询**：设置 → 流量·IP 归属查询（`ip_lookup_page.dart`，v0.4.13 起 ipwho.is HTTPS，留空查当前出口）。
- **协议级延迟探测**：`tsubasa-core/src/probe.rs::look_rtt`（Chrome QUIC-look 握手，1.8 s 超时）；JNI `nativeProbe`；代理页标题栏测速按钮并行探测全部节点，每行显示 ms / 超时。
- **验证（MuMu，v0.2.5）**：`cargo test` 27 通过（tsubasa-core 25 + yamabiko-android 2）；规则包日志 352,694 条 / 解析 94 ms；手工规则 example.com 精确=直连时 `direct=1 sfx=0` 且 example.com 载入；`www.apple.com`（规则包 direct 后缀）载入且 direct=1；paths=4 仪表盘 4/4 活跃；域名查询 `www.apple.com → 直连（命中规则）`；流量账本今日有累计；IP 查询显示出口归属；延迟探测显示 240 ms / 465 ms。
- **已完成**：`-client-to-client`（v0.9.0：NL 节点 TSUBASA_FLAGS 已启用）；按地址自动拉规则包（自定义规则集，v0.4.9 起）。
- **v0.10.0 已完成**：DNS 规则台（核心 `names.rs`，IPv4 UDP DNS 直连/拦截/通过）、`names.probe`（国内 DNS 解析 + 国内登记表判断）。
- **v0.11.0**：iOS 也接入本地 TLS relay 回退（`ios/Shared/LocalTlsRelay.swift`，`NWConnection` + 同一 length-prefixed framing，UDP 无应答自动走 8443/TLS）。
- **仍未做**：通用上游 TCP/TLS look（当前均为自有 relay 方案）。


## 0.2.4 新增（同步上游 300.04 / 300.05 到 Rust 重写）

- `tsubasa-core/src/countries.rs` + `countries.bin`：上游 `internal/countries` 的同一张登记表（239 国、180,509 条网段，按地址排序且互不重叠，二分查找；`cn` 5515 条、`jp` 3207 条、`us` 30265 条）。单测覆盖总数/`cn` 网段/样本/包含判断
- `route.domestic`：`RouteCfg { rule_mode, domestic: Option<[u8;2]> }`；规则模式下国家登记网段内的 IPv4 目标直连（`direct.rs` 本机拨出），其余走流层；`domestic = none` 等价全部走隧道；IPv6 永不直连
- JNI/通道：`nativeStart` 增 `domestic` 参数；`nativeCountries()`（全部代码）、`nativeDomesticInfo(cc)`（`{cc,count}`）；Dart `AppState.domestic / domesticCount / countryCodes`，`setDomestic` 存盘 + 已连接时重启
- UI：分流页新增「家乡国家」卡（点开 `country_page.dart`：不设 + 239 国，国旗/中文名/代码，搜索中英文与代码）与「IPv6」分段（拦截 / 经隧道）；仪表盘出站模式说明与设置页副标题同步改为「<国家>登记网段直连」；节点编辑「内网地址」支持逗号叠 IPv6 并通过校验（`Uri.parseIPv6Address`）
- IPv6 经隧道（route.ipv6 = tunnel）：smoltcp 开 `proto-ipv6`，`NetStack::new(local, local6)` 配 `fd09::2/64` + `add_default_ipv6_route`；`input()` 分 v4/v6（v6 仅普通 TCP 头 40 字节→流层，`[addr]:port` 目标串；扩展头/UDP/ICMPv6 走裸 DATA）；stats 增 `six_flows`，日志 `v6_flows=`
- 客户端接线：Dart 在 ipv6Mode=tunnel 且节点内网地址无 IPv6 时自动补 `fd09::2/64`（空则 `10.9.0.2/24,fd09::2/64`）→ Kotlin 逗号解析逐条 `addAddress`，有 IPv6 时 `addRoute("::", 0)`；block 模式不传 v6（现状 IPv6 拦截）
- 新节点：`-tun-addr 10.9.2.1/24,fd09::1/64`，tsubasa 300.05 网关同时做 `NAT fd09::/64`；主机有 IPv6 出口
- 节点脚本（`yamabiko-node-install`）：跳跃开启时 `-listen :PORT-PORT+7`（tsubasa 端口范围），`tsubasa-net.sh` 用 nft 把跳跃 dport 分散到该范围（无 nft 时退回 iptables 到首端口）；`--tun-addr` 接受 IPv6 后缀（校验取逗号前 IPv4）；卸载同时删 nft 表 `tsubasa_hop`
- 实测（MuMu，新节点 300.05 + 端口范围 15300–15307）：
  - 规则模式 cn：日志 `route: 规则模式（cn 登记网段直连 5515 条，其余经隧道）`，百度+example 载入，`direct=7 flows=11 sfx=110 sfrx=105`
  - 分流页→家乡国家搜索「jp」选日本：自动重连，`route: 规则模式（jp 登记网段直连 3207 条…）`
  - IPv6 经隧道：`tun addr: 10.9.2.2 + fd09::2`，`ipv6.google.com` 载入（页面显示法国区域），`v6_flows=8`、`six_flows` 增长、`v6_skipped=0`
  - IPv6 拦截：切回后 `tun addr: 10.9.2.2`，`v6_skipped` 增长、`v6_flows=0`，`ipv6.google.com` → `ERR_NAME_NOT_RESOLVED`
  - 静态：`cargo test -p tsubasa-core` 22 通过（含 v6 SYN/SYN-ACK、无 v6 地址拒绝、countries 3 个）；`cargo test -p yamabiko-android` 2 通过（tun addr 拆分、domestic 校验）
  - 节点：CLI 经 15300 / 15303 / 15555 / 15999 均 `HTTP/1.1 200 OK`（端口范围 + nft 跳跃）
- 仍未做：域名规则 desk（DNS/SNI 嗅探）、探测（names.probe）、按地址拉取的规则包与 IP-CIDR 路由、多路径核心、-client-to-client 等（v0.4.13 起分流页有 NextDNS DoH A/AAAA 诊断）

## 0.2.3 新增

- 仪表盘「链路详情」恢复 `_TracksCard`（多路径轨道）：轨道 1 活跃 + 延迟条 + RTT + 丢包（stats.hasLink 时）；未连接显示提示；节点 paths>1 附注核心单路径
- 节点编辑恢复「高级网络选项」折叠面板（节点名称/服务器地址/连接密钥命名对齐 trial）：握手伪装、伪装协议、传输策略、多路径并发 step、端口跳跃、TLS 域名 (SNI)、内网地址
- `NodeConfig` 增字段 `tunAddr/obfs/obfsPrefix/paths/transport/hop/fec/look`（JSON、tsubasa:// 链接往返）；`hopRange` / `serverAt`
- 连接时端口跳跃：hop 有效则每次连接在 [lo,hi] 随机选端口；内网地址走 `startVpn(tunAddr)` → VpnService `addAddress(a.b.c.d/len)` → JNI `nativeStart(..., tun_addr)` → `NetStack::new(local)`（默认 10.9.0.2/24，日志 `tun addr: …`）
- 实测新节点（tsubasa-tun 300.05、新密钥）：节点初始 10.9.0.0/24 与同机另一条 TUN 的 10.9.0.0/30 冲突导致隧道下行全丢（recv=0）；改为节点侧 `-tun-addr 10.9.2.1/24`、客户端内网地址 10.9.2.2/24 后正常：example.com 载入、百度 direct=9、sfx=48/sfrx=58、recv=90，端口跳跃经 15000-15999 生效
- 已知未生效（仅保存）：握手伪装/伪装协议/传输策略/多路径并发/FEC 开关（核心固定 Chrome QUIC look、UDP、单路径）

## 0.2.2 新增

- 分流 v0.1（IP 级）：`chnroute.rs`（内嵌 4139 条国内 CIDR，`contains` 二分）、`direct.rs`（本机 `TcpStream` 直拨 + 读/写线程 + 通道）、`netstack.rs` `RouteCfg`（规则模式按 dst IP 选直连 / 流）；stats 新增 `direct_flows` / `direct_tx` / `direct_rx`，日志 `stats: … direct=N`
- 仪表盘「出站模式」卡（规则模式 / 全局模式 + 说明），切换后自动重连；设置新增「分流」入口 + 分流页（模式、国内网段 4139 条 · 2026-12-17、本次直连 N 条、直连流量 ↑/↓）
- JNI `nativeStart(..., split)`、`nativeChnrouteInfo()`；通道 `chnrouteInfo`；`AppState.setSplit` 存盘 + `restart()`、`loadChnrouteInfo()`
- 实测（MuMu）：规则模式百度 → `direct=6/9`、直连流量 ↑19.4 KB / ↓106.3 KB；全局模式百度 → `direct=0`、`sfx=171`；分流页/设置入口正常；cargo test 17 通过
- 未做：域名规则（DNS desk / SNI）、探测、通道、规则包、最近判定、实时连接列表

## 0.2.1 新增

- 节点测速：Rust 核心 `fetch.rs`（`FetchJob`/`FetchDrive`，经 `Conn` 流层做一次性 HTTP/1.1 GET）+ JNI `nativeFetch` + MethodChannel `fetch`；App 侧 `AppState.runSpeedTest`；仪表盘 `_SpeedTestCard`（测速 / 重测、`↓ xx Mbps`、`首字节 xx ms · 经隧道下载 10 MB`）
- 实测：10,485,760 字节 3/3 成功，16.9 / 19.2 / 83.5 Mbps，TTFB 252 / 255 / 443 ms
- 踩坑记录：流上 `open` 后立刻带 FIN 写请求，服务器会拒掉流（RESET）；请求写出不带 FIN 即可。`fin_recv` 在 FIN 帧到达即置位（可能还有数据在途），判完成要用 `stream_finished`
- 修：README 链路详情截图上露出的主机地址已打码（删库重建 + 重推 + 重建 Releases）

## 0.2.0 本轮新增

- 仪表盘按 trial 重写：状态卡片（质量 chip）、网络速度双折线、链路详情（延迟/通道/累计 + 抗丢包成效）；移除了「Rust 核心」与实时计数卡
- Rust 核心：流层链路统计（`rtt_us / min_rtt_us / loss_pm / cwnd / sent_pkts / delivered / lost / rebuilt / repaired / repairs / bw / cc`）与日志环形缓冲、JNI `nativeLogs`
- 分应用代理（Kotlin VpnService 允许/排除应用 + 应用列表 MethodChannel + 设置页入口）
- 订阅页、导入页、诊断日志页
- 节点页对齐 trial：标题「代理」、搜索、已保存节点计数、复制链接、左滑删除、添加菜单
- 设置页对齐 trial 的分区（外观与主题 / 分流与代理 / 运行诊断 / 设计 / 版本与更新）
- 底部 tab 文案对齐：仪表盘 / 流量 / 代理 / 设置
