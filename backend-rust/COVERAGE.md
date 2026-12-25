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

## 2B

新增上传、列表、详情、重试，累计 21 个业务操作，142 个合成 Java/Rust HTTP 对照。未取得原样本，无法逐条比较第 1–52 步。按第 47 步前需要失败任务的说明，`tests/Reference.java` 在临时库调用 Java 的 claim、failPermanently 和 succeed。Rust 端启动真正的独立 Worker，回环 Qwen 替身先返回 429，重试后返回两条候选。对照上传类型、补充说明、重复键、冲突、跨租户、摘要与详情、UUID、Location、重试清空状态、候选顺序及重放。比较时对成功或失败的时间分别验证格式和关联。

- Java 返回小写状态，但 GET 查询参数按枚举要求大写。实测小写 failed 为 400，已在 Rust 对齐，两个分支均保留测试。首次扩展单账号场景达到 Java 测试限流，改用单独的合成上传账号。
- `tests/postgres/ocr.rs` 覆盖像素上限、落盘后审计失败补偿、并发同键上传、清理锁与重试、Worker 权限、两个进程竞争、租户记忆隔离、过期重领、迟到结果、503 退避、最后一次租约超时。原小程序服务在收到收款提交后模拟断网，再从合并日志继续，最终两单一笔 30.01 元收款。
- 尚缺真实手机 HEIF/HEIC 兼容性、供应商识别质量和延迟、真实共享卷断连与恢复、原始 JSON 样本。合成 PNG 和本地协议替身不提供这些证据。
