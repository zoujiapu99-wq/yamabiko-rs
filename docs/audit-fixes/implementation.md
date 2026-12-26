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
