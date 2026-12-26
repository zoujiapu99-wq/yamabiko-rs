# Marmot Rust — tsubasa 协议的 Rust 重写

<p align="center">
  <img src="docs/icon.png" width="128" alt="Marmot Rust icon">
</p>

自用 Android 客户端（[Marmot Android](https://github.com/jidori0527/marmot-android)）的 Rust 重写工程：会话层、流层、隧道数据面、设备端 TCP 栈（smoltcp）与 Flutter UI 都在这个仓库里。分里程碑推进，每一项都可验证。

安装包见 [Releases](https://github.com/jidori0527/marmot-rs/releases)。

## 截图

| 仪表盘 | 链路详情 |
|---|---|
| ![仪表盘](docs/screens/dashboard.png) | ![链路详情](docs/screens/details.png) |
| **分流** | **流量** |
| ![分流](docs/screens/split.png) | ![流量](docs/screens/traffic.png) |
| **代理** | **设置** |
| ![代理](docs/screens/nodes.png) | ![设置](docs/screens/settings.png) |
| **分应用代理** | **诊断日志** |
| ![分应用代理](docs/screens/per_app.png) | ![诊断日志](docs/screens/logs.png) |

（README 截图里的节点地址已打码。）

## 里程碑

- **0.20.x（Rust 重写协议同步）**
  - [x] 0.20.7：同步 tsubasa 310.29 wire protocol 2 —— v2 fields 侧信道（report/seen/every/hops）、握手版本 2、TALLY 310 格式
  - [x] 0.20.8 / Android 0.19.5：iOS 切节点先停后起（不再被系统 supercede 出 reason=11）、连接中瞬态 stats 不再当错误上报；客户端路径发送历史扩到 16384、连接窗口对齐 64M/16M；Android 三个 ABI 全量重编并固化 `scripts/build-android-apk.sh`（0.19.4 APK 误用了旧 .so，0.19.5 已替换，请勿再用 0.19.4）
  - [x] 0.20.9 / Android 0.19.6：移植 310 的精确二项概率丢失判定（FEC 修复 sizing + BBR `pastLine` / `againOnLine`）：随机丢包路径在 startup 结束时按已测丢包率重开 startup，不再卡在降速后的估计；应用受限轮次不再提前结束 startup
  - [x] 0.20.10 / Android 0.19.7：iOS/lane 隧道补 15 秒 keepalive（修长时空闲会话被服务端回收）；8 秒无回包自动重握手，超 2 分钟重建流层/netstack；iOS 扩展内存限额（128K×32 流）、输入队列 8 MiB、UDP 账本清理、FFI 线程局部串、停止 join；合并 PR #9 备份恢复 / PR #10 磁贴刷新
  - [x] 0.20.12 / Android 0.19.8：应用名统一为 Marmot Rust；反馈附平台/版本/系统/连接状态/节点与路径/线路模式/最近错误，iOS 扩展带构建号与 trace；反馈后台改存 Cloudflare D1（不再推 Telegram）
  - [x] 0.20.13 / Android 0.19.9：切节点握手失败自动回退上一节点并重连（反馈里的死节点不再把 VPN 留在断开状态）
  - [x] 0.20.14 (iOS)：扩展每秒把 stats/core 日志写入 App Group，应用在 provider message 为空时读文件；iOS 状态 connected 时不再因 stats 超时停掉已建立的隧道；服务器排除路由 + IPv6 默认路由进入 adapter
  - [x] 0.20.15 / Android 0.19.14：同步 tsubasa 310.34（wire 2 不变）——二项概率判定加两倍标准差快速退出；切节点先探测目标、无应答保持当前连接；握手失败提前收尾并上报真实错误（不再拖到 24 秒超时）；停止时清空旧 stats；无应答时回扫 15300–15307 主端口、错误标明节点需 310+
  - [x] Android 0.19.15：无应答回扫改为始终覆盖 15300–15307（修复 50087/20638 等自选或 hop 端口漏扫）；停止/重连/握手失败时把旧路径快照一并清空，避免 `up:false` 仍显示旧 paths 流量；同步共享测速、异步 DNS、多路径后台握手、TUN 写队列与 poll deadline
  - [x] Android 0.19.16：节点级 MTU/FEC/传输策略/握手方式真正接入（VpnService 与 TUN 栈 MTU、流层 FEC 开关、TCP/TLS 传输与 TLS relay、look）；Android 热切换在后台握手，新隧道成功前旧隧道继续承载已有 TCP 流，通道切换也不再整条 VPN 重启；流量页支持日/周/月时段与按小时/按天柱状、直连候选一键设直连、直连节省卡；核心字段补充域名级直连/国内段拆分
  - [x] 0.19.10 / Android：端口跳跃 hop 每次连接从区间随机取端口；测速链接可在 设置→性能 自定义（HTTP/HTTPS，经隧道下载）；握手版本不匹配明确报 wire protocol 版本（节点 1-1 / 客户端 2-2 不再伪装成 bad parameters）；Direct 直连流全局 32 条上限；QUIC 握手默认开启
  - [x] 0.19.12 / Android：修复 HTTPS 测速的 rustls 记录/明文缓冲（MuMu 实测 2 MB 自定义 HTTPS 链接 status 200）
  - [x] 0.19.13 / Android：IPv6 节点地址按 IPv6 socket 绑定，修复 `Address family not supported by protocol`
- **M1 协议核心**（进行中）
  - [x] 会话层：Argon2id PSK、X25519 握手（initiator + responder）、HKDF 密钥派生、AES-256-GCM 数据包、RFC 6479 重放窗口（8128）
    —— `crates/tsubasa-core/src/crypto.rs`，5 个单测
  - [x] 帧编码/解码：DATA/FRAG/KEEPALIVE/PROBE/PROBEREQ/SHAPECFG/FEC*/ACK/STATUS/NACK/KEM/STREAM/PORTS
    —— `crates/tsubasa-core/src/frame.rs`
  - [x] CLI 探针 `tsubasa-cli`：握手 → DATA 帧 → ICMP echo（已对 Go 版 tsubasa-tun 服务端打通，3/3 回包）
  - [x] PQ 混合握手：ML-KEM-768 + X25519 一轮完成（`hybrid.rs`，含 Rust 版 responder）
  - [x] QUIC look：Chrome ClientHello 模板、QUIC Initial 飞行（chaff 帧）、握手包、短头数据包整形（`mimic/`）
        —— 已连生产环境实测：look 握手成功、3/3 ICMP（10.9.0.1 与 1.1.1.1 都通，8.7–9 ms）
  - [x] FEC 帧解码（FecData 内层解包；恢复见下）
  - [x] FEC 恢复（GF(256) 条纹、repair、NACK/HARQ）
  - [x] STREAM 流层（`stream/`，约 5.7k 行 Rust）：wire 帧编解码、rangeset、bytequeue、tally/arrivals、bbr 拥塞控制、GF(256) FEC、stripe 修复调度、stream 收发/流控、conn 主循环、careful resume
        —— 已端到端验证：HTTP GET 200/301；200 KB echo 往返 MATCH（51 ms）；
        经 1/9 丢包 UDP 代理仍 MATCH（repairs 53 sent / rebuilt 15）
  - [x] 节点高级网络选项 v0.2.3（SNI / 端口跳跃 / 内网地址真生效；look / obfs / transport / paths / fec 随节点保存）+ 多路径轨道卡（单路径实时数据）
  - [x] 同步上游 300.04/300.05 v0.2.4：`countries.rs` 国家登记表（239 国 / 180,509 条）+ `route.domestic`（分流页「家乡国家」239 国选择 + 搜索）；IPv6 经隧道（`route.ipv6=tunnel`，smoltcp `proto-ipv6`，内网地址逗号叠 `fd09::2/64`，v6 TCP 走流层、其余裸 DATA）
  - [ ] 上游其余：域名规则 desk（DNS desk / SNI 嗅探）、探测（names.probe）、按地址拉取的规则包 / IP-CIDR 路由、-client-to-client
  - [x] v0.2.5 续做：多路径 N 轨道（paths=4 实测 4/4 活跃）；首包嗅探（TLS SNI / HTTP Host / DNS-over-TCP）+ 显式域名/IP-CIDR 规则（直连/隧道/拦截）；规则包 10 列表下载与解析（`files/rules_pack.txt`，352,694 条 / 94 ms）；域名查询；流量账本（今日/7天/30天 + 直连）；IP 归属查询；QUIC-look 协议级延迟探测
  - [x] v0.2.6：同步上游 300.07 流层修复 —— 报告按计数说「整条都在」时也确认各包所载（STREAM 字节 / 流结束），关闭的流不再被连接一直保留（`stripe_count`，回归测试 `stripe_held_by_count_acknowledges_what_it_carried`）
  - [x] v0.4.0：仪表盘启动静默检查 GitHub Release，落后时显示「发现新版本」卡；通知/会话名统一为 Marmot Rust
  - [x] v0.4.1：流量页重做（今日直连/隧道环、近 7 天柱状账本、24 小时分布、速度渐变）；流量账本增加按小时持久化；多路径轨道显示每路 ↓/↑ 字节（核心 paths JSON 增 tx_bytes/rx_bytes）
  - [x] v0.4.2：流量页空数据环修正（隧道占比文案与空环）；核心 flow JSON 增 `local`/`remote` 端点，为应用归属铺垫；Android 侧保留 appTraffic 归属通道（UI 暂未放出）
  - [x] v0.4.3：同步上游 tsubasa 301.01 的 arm64 NEON 双路 16 字节 FEC 累加（wire 不变；Go 的 AMX 仅 Apple，Android 不走）；parse_packet 初始容量 4，减少短帧分配
  - [x] v0.4.4：设置页新增「自动设备档位」；读取 Android 核心数/总内存/低内存标记/省电/热状态，自动把连接 paths 封顶为 1-4 路（省电或高温 1 路，低端 2 路，中端 3 路，高端 4 路）；节点配置保留原值，可关闭自动档位
  - [x] v0.4.5：数据面 AES-256-GCM 换成 `ring`（ARM64 用 AES 指令 + PMULL GHASH，x86 用 AES-NI；运行时检测，缺失回退）；`aes-gcm` 仅保留给 QUIC 伪装；FEC 已走 NEON 双路累加；`.cargo/config.toml` 保留 `aes_armv8` 给伪装层
  - [x] v0.4.6：自动设备档位改为默认关闭（速度优先，保留选项）；流量页新增「实时连接」卡（核心活跃 TCP 流列表，显示域名/目标/路由/上下行字节）
  - [x] v0.4.7：启动按钮增加「正在连接中」状态（等待核心握手成功再进入运行中，超时/错误显示反馈）；设置→反馈：问题反馈页（Cloudflare Worker 转发到 Telegram）、自动提交错误日志开关；Dart/Flutter 未捕获错误与 Android 原生崩溃自动上报
  - [x] v0.4.8：设置页外观修复——颜色选择去掉外圈光晕；外观/浅色/深色分段按钮加细描边，不再只剩文字
  - [x] v0.4.9：JNI 统计/日志/连接/主机读取移到后台线程，避免核心锁住 Android 主线程导致界面卡死；清理分析器告警
  - [x] v0.4.10：悬浮玻璃菜单支持左右滑动切换（约 56px 一档）；长按菜单后拖动同样可切换，带触感反馈
  - [x] v0.4.11：QUIC-look 握手无应答时用新 UDP 源端口自动重试一次（8s + 10s），日志记录尝试次数；错误卡改为中文说明并加「重试 / 日志」按钮
  - [x] v0.4.17：握手无应答时并行探测同节点 15301–15307 端口，命中就换端口重连（节点端口被单点封锁/切换时用）
  - [x] v0.4.16：服务器地址自动规范化（裸 host 补 :15300、裸 IPv6 加方括号、校验端口），修复 connect: invalid socket address；节点编辑同样校验
  - [x] v0.4.15：域名查询 DoH 改用 NextDNS（国内可直连且不返回污染结果），Cloudflare / Google 兜底
  - [x] v0.4.14：修复 Android 13+ 上下载完成广播接收标志，更新 APK 下载完后真正自动拉起系统安装器
  - [x] v0.4.13：应用内更新：下载 APK 完成后自动拉起系统安装器（不再跳浏览器）；流量页缩减为今日/实时速度/近7天+30天/域名排行四张卡；域名查询合并 DoH A/AAAA 结果；IP 归属查询改走 ipwho.is HTTPS；设计参数拖动不再重建整个 App，修复滑动卡顿
  - [x] v0.4.12：规则包每日后台检查，按 manifest 的 sha256 只下载变动列表并校验完整性；分流页新增 DoH 解析（DNSPod DoH 优先、阿里 DoH 回退，显示 A / AAAA 与域名规则判定）
  - [x] v0.3.9：合并 PR #1/#2：自定义规则集 URL 导入（YAML / Clash 文本 / dnsmasq / 纯域名与 IPv4 CIDR），持久化、24h 刷新、逐条开关；合并 PR #3：Android 快捷设置磁贴开关 VPN
  - [x] v0.3.8：UDP 隧道 socket 申请 4 MB 收发缓冲（1G 链路突发不再卡在 208 KB 内核队列）；`poll_mixed` 的 pollfd 改栈上数组，热路径不再每轮 malloc；Go 版 TUN 读批 64→128；本机 4 路径 QUIC look 实测 50 MB / 438–500 ms（约 0.85–0.91 Gbps，服务器 cap 1 Gbps）
  - [x] v0.3.7：今日按域名持久排行（`host_ledger`，重启/跨小时保留当天；流量页新增卡片）；README 图标；仓库更名 Marmot；`flutter analyze` 无 error
  - [x] v0.3.6：切换节点自动「停→连」并在仪表盘显示「正在切换到…」；后台空闲 poll 250ms→1000ms 降唤醒；折线图加 RepaintBoundary 降重绘；对齐 trial 2.9.22
  - [x] v0.3.5：应用内「下载更新」（GitHub Release APK → DownloadManager 通知安装，`downloadApk` 通道）；
  - [x] v0.3.4：新节点默认 4 路多路径；多路径轨道卡按配置路径数补齐（缺的显示「未建立」），不再只显示 1 条；
  - [x] v0.3.3：FEC 改 ARM64 NEON / x86_64 SSSE3 nibble 查表（k=64 28 次 repair 1.16ms→0.19ms，约 6×；含随机尾部回归测试）；TUN 批量读上限 128；后台空闲 poll 恢复 250ms，后台只降统计/JSON 频率、数据面全速；
  - [x] v0.3.2：Flutter 退后台停轮询并通知核心（native 空闲 poll 250ms→1s、统计 5s→30s、JSON 500ms→2s）；
  - [x] v0.3.1：新增本次按域名流量（`hosts_json`，前缀嗅探域名或地址）；
  - [x] v0.3.0：速度 —— smoltcp `SOCK_BUF` 64 KB→512 KB（单流窗口 8 倍）、TUN 非阻塞批量读（最多 64 包/轮）、每轮少一次 pollfd 分配、GF(256) 乘法表（修 FEC 约 1.5×）、空闲 poll 250ms；省电 —— 后台停 500ms 统计轮询、空闲 keepalive 1s→15s；分流页补「最近判定」「实时连接」（核心 `flow_json` / `decisions_json`，JNI `nativeFlows` / `nativeDecisions`）
  - [x] v0.5.0：应用排行接入（TCP + UDP/QUIC） —— Rust 核心按流累计应用字节 + `pending_owners`/`set_owners` 归属；Android VpnService 用 `getConnectionOwnerUid` 标注应用；流量页排行卡支持域名 / 应用切换，今日应用账本持久化；实时连接显示应用名（MuMu 实测浏览器 127.2 KB，重启保留）
  - [x] v0.6.0：热切换（保留 TUN/VPN 接口的快速重连，旧 TCP 流重置）；TCP/TLS 回退（本地 TLS relay + 节点 UDP relay，UDP 无应答时自动切换）
  - [x] v0.7.0：逐跳状态帧（Status 0x0b）采集与显示，公网丢包取最差跳；`delivered` 沿用流层字节计数
  - [x] v0.8.0：通道（lanes）——通道映射到独立节点 session，域名规则 verdict 可写通道名，通道 TCP 流走该节点；分流页可新建/切换/删除通道
  - [x] v0.9.0：iOS（Rust core + SwiftUI + NetworkExtension）——`crates/yamabiko-ios` C ABI、`ios/` 工程、`ios.yml` CI；unsigned IPA
  - [x] v0.9.0：`-client-to-client`（NL 节点已启用）；按地址自动拉规则包 = 自定义规则集（v0.4.9 起已存在）
  - [x] v0.10.0：DNS 规则台（IPv4 UDP:53 直连/拦截/通过）与 names.probe；iOS 节点/规则/通道/DNS 台/图标；Android 同步
  - [x] v0.11.0：iOS 本地 TLS relay 回退（NWConnection，UDP 无应答时自动转 8443/TLS，沿用 Android 同一 framing）
  - [ ] 仍未做：通用上游 TCP/TLS look
  - [ ] 多路径核心（paths / PORTS / 端口跳跃切换 / pathSet）
- **M2 Android**（`crates/yamabiko-android` + `android/`）
  - [x] 数据面：`tunnel.rs`（look 握手 + IP-in-DATA + keepalive）、CLI `--tunnel`
  - [x] JNI + VpnService 薄壳（`dev.yamabiko.rust`，AGP 9.3.1 内置 Kotlin）
  - [x] 设备端 TCP 走 stream 层：`netstack.rs`（smoltcp 0.12 AnyIP；按「目标 ip:port」listen）
  - [x] 模拟器实测：Chrome 经隧道加载 example.com；TCP 由 stream 帧承载（`sfx/sfrx > 0`）
- **M3 UI**（`flutter/yamabiko_rs`，Flutter 3.50）
  - [x] 底部 4 tab：仪表盘 / 流量 / 代理 / 设置；外观对齐 trial（见 `docs/PARITY.md`）
  - [x] 仪表盘：状态卡片（状态、主机、质量 chip、圆形开关、运行时长、节点）、
        网络速度（↑/↓ 速率、累计、60 秒折线）、链路详情（当前延迟 / 传输通道 / 累计、
        抗丢包成效：公网丢包 / FEC 补回 / 应用层残余 / 等级分）、错误卡片 → 核心日志
  - [x] 流量页：本次会话字节（TUN 入 / 出）、实时速度折线、去向构成
  - [x] 代理页（节点）：搜索、已保存计数、选中、左滑删除、复制 `tsubasa://` 链接、
        编辑参数、添加菜单（导入链接 / 订阅链接 / 手动添加）
  - [x] 导入页（`tsubasa://` 解析 + 剪贴板）、订阅页（直链或 base64 列表，
        替换上次订阅节点）、节点编辑（名称 / 服务器 / 密码 / look SNI）
  - [x] 设置：外观与主题（自动/浅色/深色、7 调色板）、分应用代理、诊断日志、设计参数、
        应用版本号展示
  - [x] 分应用代理：不启用 / 仅选中 / 排除选中，应用列表来自 `listApps`，
        经 VpnService `addAllowedApplication` / `addDisallowedApplication` 生效（重连后）
  - [x] Rust 核心补充：流层链路统计（`rtt_us / min_rtt_us / loss_pm / cwnd / sent_pkts /
        delivered / lost / rebuilt / repaired / repairs / bw / cc`）与 400 行日志环（JNI `nativeLogs`）
  - [x] 模拟器实测：启动 → look → Chrome 加载 example.org / neverssl；设置「排除选中」浏览器后
        重连，浏览器流量不再进隧道；切「仅选中」浏览器后重连，浏览器流量经流层（`sfx>0`）；
        订阅链接更新/重复更新不重复；导入 tsubasa:// 链接、左滑删除；诊断日志页有内容；
        节点测速 3/3 成功（16.9 / 19.2 / 83.5 Mbps，TTFB 252 / 255 / 443 ms）
  - [x] Rust 核心 fetch（经流层一次性 HTTP/1.1 GET）+ 仪表盘节点测速卡片（10 MiB，TTFB 与 Mbps）
  - [x] 分流 v0.2：规则 / 全局模式、家乡国家登记网段直连（Rust netstack 按流直拨 / 本机 TcpStream）、IPv6 拦截或经隧道、分流页 + 国家选择页
  - [ ] 分流的其余部分（域名规则 / 探测 / 通道 / 规则包 / 最近判定 / 连接列表）、多路径核心、
        流量账本（今日/7天/30天、域名排行、应用排行、时段分布、按天）、IP 归属查询
        —— 逐项状态与原因见 [`docs/PARITY.md`](docs/PARITY.md)

## 本机构建环境与验证要点

- 仓库路径：`/opt/data/build/yamabiko-rs`（cargo；`RUSTUP_HOME=/opt/data/.rustup`、`CARGO_HOME=/opt/data/.cargo`；rustc 1.100.1，装 3 个 Android target）。
- 已验证：M1 通（look / 流层 / BBR / FEC；多路径未做）；M2 Android 壳通（`yamabiko-android` JNI + `VpnService`），MuMu 上 Chrome 经 streams 加载 example.com（smoltcp netstack）。
- 实测条件：节点须用公网 IP:15300；VPN 应用须 `addDisallowedApplication`；AGP 9 用内置 Kotlin。

## 构建 / 测试

```sh
export RUSTUP_HOME=/opt/data/.rustup CARGO_HOME=/opt/data/.cargo
cargo test --release
cargo build --release
```

对本地服务端（QUIC look，host 网络）：

```sh
./target/release/tsubasa-cli --server 127.0.0.1:15300 --look quic --look-name www.cloudflare.com --target 1.1.1.1 --source 10.9.0.2 --count 3
```

流层测试（`--stream HOST:PORT`，加 `--stream-echo N` 做 N 字节回显校验）：

```sh
./target/release/tsubasa-cli --server 127.0.0.1:15300 --look quic --stream example.com:80
./target/release/tsubasa-cli --server 127.0.0.1:15300 --look quic --stream 172.17.0.1:19998 --stream-echo 200000
```

对测试服务端（无 look）：

```sh
# 服务端（容器；tsub9 避免和默认 tun 冲突）
docker run -d --name tsubasa-test --privileged --network host \
  -e TSUBASA_PASSWORD=... \
  -e TSUBASA_FLAGS="-mode server -listen 127.0.0.1:25300 -tun-addr 10.9.1.1/24 -multi -tun tsub9 -streams" \
  yamabiko-node:1.2.1-idle-quiesce-rc3.1

./target/release/tsubasa-cli --server 127.0.0.1:25300 --password ... --count 3
```

## Android / Flutter 构建

```sh
# 核心库（两个 ABI）
export RUSTUP_HOME=/opt/data/.rustup CARGO_HOME=/opt/data/.cargo
cargo build --release --target aarch64-linux-android -p yamabiko-android
cargo build --release --target x86_64-linux-android -p yamabiko-android
cp target/aarch64-linux-android/release/libyamabiko_android.so \
   flutter/yamabiko_rs/android/app/src/main/jniLibs/arm64-v8a/
cp target/x86_64-linux-android/release/libyamabiko_android.so \
   flutter/yamabiko_rs/android/app/src/main/jniLibs/x86_64/

# Flutter 壳（方法通道 `yamabiko_rs`：startVpn / stopVpn / vpnActive / stats）
cd flutter/yamabiko_rs
flutter build apk --release   # → build/app/outputs/flutter-apk/app-release.apk
```

`android/`（仓库根）是 M2 的无 UI 纯 Kotlin 壳，保留作最小复现；日常用的是
`flutter/yamabiko_rs`（同一个 applicationId `dev.yamabiko.rust`，两者互相覆盖安装）。
