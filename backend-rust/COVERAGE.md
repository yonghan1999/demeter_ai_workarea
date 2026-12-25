# 验证范围

## 2A

`scripts/reference.sh` 的 Java/H2 和 Rust/PostgreSQL 使用两个全新数据库，分别注入换码替身。以下为 `tests/diff.py` 的合成请求标签，17 个不同的方法和路径。测试维护各端独立的动态 ID 字典，关联父子对象、删除结果、Location、版本、时间戳与重放。无序标签按集合比较，建议和分页内容按返回顺序比较。

| 操作 | 代表场景 |
|---|---|
| 登录、退出、个人资料、昵称 | alice、renew、revoked、nickname、same-name、other-profile |
| 建单、列表、详情、编辑 | create-current、query-*、export-*、paid-detail、paid-edit、edit-snapshot |
| 收款、流水、冲正 | payment-current、ledger、retry-reverse、original-after-reverse |
| 托运人建议、解析、搜索建议 | shippers、resolve、unresolved、search、search-limit |
| 单删、批删、恢复 | delete-again、deleted-create、partial、batch-retry、restore-other、restore-retry |

`tests/client.cjs` 只替换网络传输、微信存储、文件和栅格渲染，执行原服务的过期草稿冲突、同日 101 条筛选跨页、去重、总金额与 PDF 生成逻辑。真机文件、画布、分享、HTTPS 及微信换码仍需验证。真实 PostgreSQL 的独立连接等待、并发版本冲突、跨租户批删回滚、跨北京时间午夜和会话撤销见 `tests/postgres.rs`。Java 运行对照不能代表 MySQL 的所有排序规则。

第一阶段只读复核在 aad74366c7f0 发现高风险的注销竞态。收款仅发一个字节，注销返回 200 后续发其余内容仍入账。原 `src/http_v1/mod.rs:143–196` 在读取完整请求前鉴权，`src/billing/write.rs:38–61` 缺少事务内复核。2A 修正后同一复现得到 401、已收为零。另有等锁时注销的自动回归。

当前工作区无 START.md、迁移设计、52 步 JSON、SQL 原型。只按任务明确的 25、26、29 语义验证重放，无法确认样本逐步等价。合成场景独立计数。
