# 审计后续实现记录

基线：82eac9e。范围为复查 17–24、审计优化 2.1–2.8 / M1–M5、新功能缺项。

## 段 A

| 条目 | 处理 |
|---|---|
| 17 | Flutter 保存、加载、备份恢复规范化 ASCII 通道名，历史冲突保留第一项，保留路由动作名不可作为通道名。规则引用本就忽略大小写。 |
| 18 | Tunnel 记录成功握手实际承载并在同地址重连时保留；冷启动/热切换发布实际承载，Direct 使用 active()；重连 session 已在基线修好，新增统计纳入 reset。 |
| 19 | lanesWire 第六列携带独立 FEC，Android/iOS 独立配置 Conn；Flutter 使用现有 rules 参数的注释元数据显式传入主节点 FEC，兼容不修改 Swift 的要求。iOS Rust 补 look/fec/diag。独立 SwiftUI 壳未新增 FEC 控件。 |
| 20 | 辅助 Conn 轮询同时检查已到期 deadline，覆盖 ACK/控制计时器的回归测试。 |
| 21 | 诊断通过同一规则参数附带配置通道名，保留规则行号；所有缺字段/未知动作/多字段记录 bad；关键词/CIDR 去重改集合；Flutter 忽略过期诊断响应。离线诊断描述配置通道，无法确认通道握手是否成功。 |
| 22 | 完整配置键增加 MTU/TUN/obfs；先保留完全匹配，再按唯一名称+地址、唯一地址保留 ID，歧义时不误合并；当前 tsubasa 订阅无服务端稳定 ID。修复刷新重复追加和确认预览后再次下载的问题。 |
| 23 | 分块大小、CRLF、trailer 严格增量解析，完整 trailer 后立即结束；非法/截断分块失败。 |
| 24 | 未完全修复：写入位于禁止修改的 Swift startStatsWriter / handleAppMessage。Rust 返回缓存仍不能阻止 Swift write。段 B 降低 Flutter 请求频率以减少消息触发的重复写入；每秒定时写入需后续获准修改 Swift。 |

外层 FEC 维持上一轮“仅统计”说明，未改变协议能力。没有修改 Swift 或 docs/PARITY.md。

## 段 B：逐项优化评估

| 审计项 | 处理及边界 |
|---|---|
| 2.1 / M1 配置一致性 | 新建 core/config.rs，Android JSON 配置迁入公共 TunnelConfig，版本 0 迁至 1，拒绝未来版本；两平台共享 LaneConfig/FEC/大小写去重解析。未替换所有 Dart/Swift 配置类型，保持现有 ABI。 |
| 2.2 / M1 恢复事务 | 基线已实现暂存、更名、失败回滚及记录失败隔离；沿用并跑现有故障注入测试。本轮补导入通道规范化。未迁移 SQLite，以免改变存储格式和扩大迁移风险。 |
| 2.3 / M2 生命周期 | 基线已实现通道槽位回收、候选切换及 Relay 回收；保留实现及回归测试。未重新迁入完整 LaneManager。 |
| 2.4 / M3 iOS 事件驱动 | Rust 通过共享 EventWake 同时等待 socket、输入、停止与 deadline；DNS/Direct/测速/重连仍以 10ms 上限推进异步结果，普通空闲最长等待 1s；没有宣称实测功耗收益。Swift 文件定时写入尚未改变。 |
| 2.5 / M3 内存预算 | 已有 Direct 有界队列、单流/全栈预算及背压；全栈预算按平台流上限缩放（iOS 32 流为 8MiB，Android 最大 16MiB，仅转发等待队列）；不是总进程 RSS 上限，未替换系统内存压力 API。 |
| 2.6 / M3 Android 调度 | 复用 pollfd/range Vec；避免重复取主通道 fd；Tunnel 活动路径索引改固定数组；段 A 修复辅助 deadline；选路本已无堆分配。仍保留 Tunnel 内层零超时 poll，避免改变收包与握手挂接语义；Direct 事件统一尚未重构。 |
| 2.7 / M3 规则索引 | 关键词预编译 Aho–Corasick 自动机（保留最早源行优先级）；CIDR 前缀索引最多 33 次查询；RuleSet 以 Arc 共享不可变编译数据，clone 不再复制规则；国家表保留现有二分查找。规则仅在引擎线程发布，无跨线程可变读取，暂不引入 arc-swap。 |
| 2.8 / M4 公共 Engine | 提取共享配置、事件等待/唤醒模块并实际接入；完整 Engine 生命周期/路由/重连迁移未完成，需要 Android/iOS 设备回归。模拟基础设施在段 C。 |
| UI / M5 页面刷新 | 已有 LiveBuilder 隐藏页面暂停；前台统计从 500ms 降为 1s，详细 flows/decisions/hosts/apps 从 2s 降为 5s，后台仍暂停。减少 iOS 消息引发的重复落盘，但不能消除 Swift 每秒定时写。新增页面在段 C。 |

索引测试覆盖重叠关键词、Unicode、1024 个穷举输入、CIDR 首条优先及 Arc 共享。未做设备 CPU、吞吐或功耗测量；不把复杂度改进当作实测性能结论。
