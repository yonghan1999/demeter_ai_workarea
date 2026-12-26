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

## 筛选兼容性回归

当前累计 180 项 Java/Rust 合成对照。包含 `wide-create`、`status-empty`、`status-space`、`status-tab`、`status-spaces`、`status-ideographic`、`status-upper`、`wide-keyword`、`wide-shipper`、`wide-shippers`、`wide-search` 和 `wide-wildcard`，保留非法状态的 400。PostgreSQL 测试在默认 `C` 沙箱验证全角大小写、起终点与标签、字面通配符、管理台筛选，以及空状态返回已收和未收账单。小程序服务用全角小写关键词、标签和状态筛选 101 单，另设两张不应命中的账单，核对跨页去重与总额 1010 元。

本轮增加 26 项。覆盖重名参数、两页导出、日期及分页的空白、JSON 媒体类型、原始标签集合上限与空值、冲正重放对应的父账单和租户、错误码及失败后的实收、余额和版本。轮询的时间关联区分同一任务的重试前后两次运行，同一运行内仍核验时间戳一致。

独立的非 OCR 边界复测另有 18 项与 Java 表现不同，未计入上述通过数。保留以下约束，切换前需用历史草稿和待办确认。

- 3 项未知筛选（账单 origin、流水 sort 或 status）明确拒绝，3 项未定义路径统一返回资源错误，不返回 Spring 静态资源文案。
- 3 项 JSON 类型强制转换（数字昵称、数字托运人、字符串批删 ID）与 2 项非标准日期（本地日期时间、数组）返回 400。
- 付款时间 paidAt 要求带时区的日期时间，空串和数字纪元均拒绝，省略时由服务端填写。数据库和响应使用微秒精度，最高 9 位小数的输入保留在原命令比较中。这 3 项与 Java 的宽松绑定或首次响应精度有别。
- 昵称、托运人、路线和名称解析去除首尾 Unicode 空白，含全角空格。由此产生的 4 项差异包括拒绝空名称和去空白后起终点相同。保留这些校验，避免同一名称因空白生成不同的重放内容。

## 2B

新增上传、列表、详情、重试，累计 21 个业务操作，2B 提交时有 142 个合成 Java/Rust HTTP 对照。未取得原样本，无法逐条比较第 1–52 步。按第 47 步前需要失败任务的说明，`tests/Reference.java` 在临时库调用 Java 的 claim、failPermanently 和 succeed。Rust 端启动真正的独立 Worker，回环 Qwen 替身先返回 429，重试后返回两条候选。对照上传类型、补充说明、重复键、冲突、跨租户、摘要与详情、UUID、Location、重试清空状态、候选顺序及重放。比较时对成功或失败的时间分别验证格式和关联。

- Java 返回小写状态，但 GET 查询参数按枚举要求大写。实测小写 failed 为 400，已在 Rust 对齐，两个分支均保留测试。首次扩展单账号场景达到 Java 测试限流，改用单独的合成上传账号。
- `tests/postgres/ocr.rs` 覆盖像素上限、落盘后审计失败补偿、并发同键上传、清理锁与重试、Worker 权限、两个进程竞争、租户记忆隔离、过期重领、迟到结果、503 退避、最后一次租约超时。现行小程序的断网场景见下一节。
- 尚缺真实手机 HEIF/HEIC 兼容性、供应商识别质量和延迟、真实共享卷断连与恢复、原始 JSON 样本。合成 PNG 和本地协议替身不提供这些证据。

## 手写账单核对与 OCR 加固

保留 21 项历史业务接口。新增的鉴权原图读取和 `review=true` 是 Rust 扩展，单独验证。Java 不提供原图读取，无法按旧接口比较。旧端会接受部分格式错误的数值与模型收款标记，新端将不确定字段留空、统一为未收，并保留候选数组位置。未知列表筛选、重复图片、重复说明、额外文件均拒绝。

| 检查入口 | 覆盖 |
| --- | --- |
| `src/ocr` 单测 | 合法千分位、异常金额、日期、分数缺失、截断页、纸面合计、合计不参与推算、合成 JPEG、PNG、WebP、HEIC/HEIF 每个截断位置与 PNG 校验码损坏、供应商暂停条件、卷替换 |
| `tests/volume.rs`、`tests/postgres/ocr.rs` | 空卷登记、重复登记和错配、运行中原图服务隔离、未发完请求先鉴权、大小写 MIME、重复参数、附加文本、原图归属与过期、摘要异常、按原位置及补录键关联建单、冲正与审计 |
| `tests/postgres/operations.rs` | 识别列表、受限重试、管理审计、原图清理、按任务到期或租约过期时间计积压 |
| `tests/client.cjs` | 真实 Rust 和 PostgreSQL 对接小程序服务，丢建单响应、换设备查询，两张未收单、零自动收款。另模拟旧版已发出一笔明确的 30.01 元收款，丢响应、查账、冲正、分别从收款页和任务恢复，原流水仍仅一笔 |
| `tests/ocr-cutover.py`、`tests/restore.rs` | 原序、同内容不同位置、交换/遗漏/重复、金额精度、错误关联、原图清点与冷恢复。加 `DEMETER_TEST_MYSQL=1` 执行隔离的 MySQL 导出 |
| `../miniprogram/tests/ocr-*.test.js`、`api-client-auth.test.js` | 四笔核对原型两种决策、分批回执、日期范围、补行、重开草稿、重复与冲正、账号变化、原图临时文件、失败重试、任务轮询、请求数量、上传限流、空页不占待办、草稿写入失败时的离开提醒、查看原单返回原行与页面绑定 |

在合成数据下，101 个任务（1 个活动）首次 2 个列表请求，下一轮仅 1 个详情。1,001 笔历史和 20 笔本次入账使用 11 个历史分页、1 次详情、20 次逐笔建单。请求计数不能推算真实识别用时。真机及目标环境仍须按[手写账单检查单](../miniprogram/tests/OCR.md)执行。

## 阶段 3 管理台

按 Java admin/api 中控制器的 HTTP 方法和路径计数，前缀 /admin。Askama 页面在独立管理进程提供，使用测试生成的口令和临时 Cookie。下表的 A、B、C 对应 `tests/postgres/operations.rs` 的 all_console_routes_and_tenant_access、admin_reversal_and_user_payment_share_the_bill_lock、maintenance_mutex_retention_and_reconciliation_alerts。测试直接请求实际服务，不依赖浏览器渲染。

| 序号 | 方法 | 后缀 | 验证 |
|---|---|---|---|
| 1 | GET | /login | A 登录页、防伪字段 |
| 2 | GET | /admin.css | A 同源样式 |
| 3 | GET | /admin.js | A 同源交互 |
| 4 | POST | /login | A 独立登录、CSRF、限流、Cookie 属性 |
| 5 | POST | /logout | A 撤销后读写失效 |
| 6 | GET | 空路径 | A 匿名重定向、概览 |
| 7 | GET | /tenants | A 状态筛选 |
| 8 | POST | /tenants/{id}/suspend | A 暂停后原会话被拒绝 |
| 9 | POST | /tenants/{id}/activate | A 重新登录 |
| 10 | POST | /tenants/{id}/revoke-sessions | A 全租户撤销 |
| 11 | GET | /users | A 关键词、显示脱敏 |
| 12 | POST | /users/{id}/disable | A 账号状态与其他租户 |
| 13 | POST | /users/{id}/enable | A 重新登录 |
| 14 | POST | /users/{id}/revoke-sessions | A 用户会话失效 |
| 15 | GET | /bills | A 过滤与 HTML 转义 |
| 16 | GET | /bills/{id} | A 越权 404 |
| 17 | POST | /bills/{id}/delete | A 权限、原因、CSRF、重放和冲突 |
| 18 | POST | /bills/batch-delete | A 整批回滚、全局授权下按租户审计 |
| 19 | POST | /bills/{id}/restore | A 恢复与注销后拒绝 |
| 20 | GET | /payments | A 流水页 |
| 21 | GET | /payment-reconciliation | A 对账异常页 |
| 22 | POST | /payments/{paymentId}/reverse | B 两个角色同时等锁、最新余额、重复冲正 |
| 23 | GET | /ocr | A 失败筛选、不泄漏提示 |
| 24 | POST | /ocr/{id}/retry | A 同键重试，C 清理后拒绝 |
| 25 | GET | /maintenance | A 运行页，C 差额告警 |
| 26 | GET | /audit | A 审计列表 |
| 27 | GET | /audit/{id} | A 事件详情和原因 |

另用 `scoped_console_reports_live_bills_and_auditable_receipts` 校验租户默认名、概览有效及历史数量、状态拆分、业务时间排序、空页计数、明细的关联流水与审计、冲正重放后操作者和原因、批删关联。A 另检查跨租户批次号相同且各自 ID 隔离。

C 还校验真实 advisory lock 互斥、已撤销会话过期清理、超期原图和孤儿文件清理、两小时内对象保留、超收一分告警与维护权限。恢复演练独立运行。没有在管理台发起后台任务。

与旧管理台的明确差异包括独立进程与凭据、租户路径使用公开 tenantId、授权范围可固定一个租户、全局维护统计只允许全局范围、OpenID 支持脱敏前缀或完整值精确查找，不支持任意中段模糊匹配。页面采用新的服务端渲染样式，未对旧 HTML 逐字比较。冲突、拒绝和输入错误分别返回 409、403、400，成功用 303 重定向。需在目标浏览器通过 HTTPS 核对安全 Cookie、代理路径、确认框、窄屏表格和分页。
