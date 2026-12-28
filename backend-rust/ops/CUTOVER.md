# 单用户手工迁移与一次切换

由负责人在目标环境执行。旧 MySQL 与新 PostgreSQL 独立。只有一个入口可写，旧业务不双写。本文说明核对规则和恢复演练，单机 Docker 环境的一次性备份、转换、导入及开放入口步骤见 [SINGLE.md](SINGLE.md)。

## 先准备证据

- 指定值班负责人、停写窗口、预计恢复点、最长中断时长、超过窗口后的决策人。记录旧版本、新提交、镜像摘要、数据库版本、V1–V8 校验结果和各项核对人员。口令、完整身份、令牌、URL 参数、原图和提示内容留在受控环境内。
- 在新空库建立 README 所列角色，由独立迁移进程运行 migrate 和 validate。通过专用导入身份写入，结束后撤回导入权限。运行账号不持有迁移凭据。各角色不得混用连接串。
- 从旧客户端清点本地草稿、待确认建单和编辑、待确认收款、OCR 合并日志、旧合并标记。尽量在旧服务完成或取消每条命令再停写。不得以清空客户端存储代替核账。保留原命令、键和结果的受控对照记录。
- 真机验证静默续期保持相同的用户 ID 和 tenantId。上线前用合成数据验证 HTTPS、限流、上传、导出、分页、支付、冲正、管理登录和卷权限。核对 Qwen 区域、费用、授权和日志处理。旧域名只转发业务 API，管理台经独立内网 HTTPS 和访问控制，健康端口仅在本机使用。

## 字段映射

| 旧来源 | PostgreSQL 目标及核对规则 |
|---|---|
| tenants.id、public_id、name、status | 建立内部 id 到 public_id 的唯一映射。所有业务外键转换为后者，写 tenants.tenant_id、name、active。客户端 tenantId 必须逐字符一致。 |
| users.id、tenant_id、open_id、display_name、status | accounts.id 保留原数字，tenant_id 按上表，app_id 来自负责人确认的原小程序，open_id 原样绑定，display_name 和 active 对应导入。核对 AppID 与 OpenID 组合唯一且指向正确租户。union_id 不用于绑定。未确认时禁止放行。 |
| auth_sessions、admin_sessions | 不迁移任何会话、口令或摘要。若新库已有测试会话，换回正式空库。旧令牌应返回 401，验证续期在重试写入前完成。 |
| bill_code_sequences.next_value | 旧实现先递增再发号，bill_sequences.last_value 取该值和历史最大编号尾数的较大者，含已删单。每租户一行。 |
| bills 与 bill_tags | 保留 id、code、version、原托运人、车型、transport_date、origin、destination、due_date 和创建、编辑、删除元数据。系统操作无用户时保留空值。标签按账单去重排序为 tags。归一化在应用层。日期保留日历日，时间戳确认原时区后转 UTC。 |
| bills.amount、payments.amount | 使用十进制定点乘 100，必须整分且在 1–9999999999 分。拒绝舍入、浮点中转、负值和越界。旧 paid_amount 与 status 只用于比对新流水推导值。 |
| payments | 保留原 id、bill_id、租户、method、paid_at、reference_no、note、创建人和时间，写 payments。source_key 必须直接来自原 payments.idempotency_key。切勿从新 commands 反填手工导入的键。已冲正项同时写 reversals，引用同租户同账单的原 payment_id，保留 reversed_at、reversed_by、reversal_reason。每笔最多一次。 |
| bills.creation_idempotency_key、支付与冲正键、business_command_replays | 映射为 commands，按租户、操作和原键唯一。保留原账单或流水外键，编辑和恢复还需原响应快照。详见下节。 |
| ocr_tasks、ocr_retry_commands | 保留 public_id、内部 id、用户、版本、状态、尝试、错误分类、时间、文件类型和字节数。原内容 SHA-256 转成 32 字节 digest。保留历史 max_attempts（1 到 20）和 attempt_count。upload_key 与去首尾空格的 hint 关联，重试保留 tenant_id、command_key 与 task_id。result 是 JSON 对象，保留 provider、providerRequestId 和 bills 的数组顺序。禁止重新排序或自动合并。 |
| ocr_volume | V8 在目标库生成唯一标识。首次绑定只针对核验过的对应卷。恢复须还原匹配的数据库和 `.demeter-volume`。 |
| OCR 原图与清理记录 | 复制至专用卷，文件名为租户公开串 UTF-8 的小写 SHA-256 十六进制、连字符、小写任务 UUID 和 .image 后缀。逐个比对原图摘要。保留 cleanup_started_at、storage_deleted_at。历史存储键禁止直接作为路径。缺图且未标记清理的任务需逐项处理。 |
| audit_events 和管理员命令 | 按租户保留事件时间、主体、动作、对象类型与标识、request_id 和经脱敏的 details。新表用 resource_id 存内部数字 ID，租户事件用 0，公开串保存在 details。系统操作标明来源，无法无损映射的历史保留在只读加密归档并出具差异表。管理员旧键同样检查未完成命令，不能直接拷贝旧摘要。 |

## 防止切换后重复入账

1. 对每个未完成请求确认旧库事务是否提交。按租户、操作、键、账单、流水、金额与时间逐条对应。没有查清的收款阻止切换。先停止旧 Worker 领新任务，等待使用中的租约结束并核对供应商结果，不迁移活租约。重复识别会产生额外费用。
2. 对待重试的已提交请求，使用原始规范化请求重建 Rust 的命令序列化和 SHA-256。按当前版本的 `billing::Command`、`Fields`、`Receipt` 和 `billing/write.rs` 复核，金额用分，保留显式传入时间与省略时间的区别、If-Match 原版本、去重排序后的标签和批量 ID、原因和可选字段。创建读取当前实体，支付和冲正读取当前流水，编辑及恢复需要原快照。禁止从已修改的实体猜原请求、填假指纹或释放已删单的原键。缺失原文时须在旧平台完结命令并确认客户端不再重试，或明确保留冲突保护并人工处理。未解决前不开放写入。
3. OCR 候选前端索引从 0 开始，键后缀从 1 开始。`ocr-merge-{publicId}-{index+1}` 和 `ocr-payment-{publicId}-{index+1}` 必须关联同一份原始候选。已建单但收款结果不明时先查原键、流水和冲正记录。保留首次命令，已冲正的记录不得自动补收。旧合并标记只允许人工核对。新端补录使用独立的 `ocr-merge-{publicId}-extra-…`，不得挤占、替换或重排原候选序号。
4. 校正 accounts、bills、payments、ocr_tasks、audit_events 等所有显式导入主键的 identity 序列。使用对应表最大 ID 与已有序列值的较大者，空表注意 is_called。公开数字不能超过 9007199254740991。不要在切换前用真实业务写入试号。

## 逐笔防重核验

V5 对每笔收款要求一条同租户、同账单、同流水、同原键的 PAYMENT_RECORDED。导入时在同一事务先写 payments（含 source_key），再写 commands，提交时检查完整性。遗漏命令、错键、重复绑定或应收日期早于运输日都会使写入失败。V4 升级只回填唯一且已存在的命令，不完整的旧库必须先查明。管理员冲正的原键写 admin_commands，操作为 ADMIN_PAYMENT_REVERSED，reversed_payment_id 指向原流水。管理员身份用空 created_by 区分。旧管理命令若缺少关联，应人工核验，不能凭时间猜测。

停写后用已配置的专用只读连接分别在两侧生成独立清单。MySQL 8 的查询需要旧库 tenants、bills、payments 的业务字段读取权限。PostgreSQL 需要目标 bill_balances 及其底表、commands、admin_commands 对应列的只读权限。只在受控目录保存核对文件，使用唯一的新目录，操作完成按数据保留要求处理。以下从 backend-rust 目录执行，连接凭据由本机受保护的客户端配置提供。

```sh
set -eu
umask 077
out=$(mktemp -d)
mysql --batch --raw --skip-column-names --default-character-set=utf8mb4 < ops/source-ledger.sql > "$out/source.jsonl"
psql -X -A -t -q -v ON_ERROR_STOP=1 -f ops/target-ledger.sql > "$out/target.jsonl"
python3 ops/verify-cutover.py "$out/source.jsonl" "$out/target.jsonl"
psql -X -v ON_ERROR_STOP=1 -f ops/reconcile.sql
```

在同一个停写窗口、所有 OCR 作业和清理均已停稳时，从同一恢复点再导出 OCR 清单。使用同一受控目录和 `umask 077`。额外授予只读身份查看两侧识别任务、重试命令、建单与收款键、目标卷标识和原图的必要权限。清单包含原始候选内容，按业务数据保护，不放入仓库、普通日志或工单。确保客户端和库使用 UTF-8，目标卷已挂到 `DEMETER_OCR_ROOT`。

```sh
mysql --batch --raw --skip-column-names --default-character-set=utf8mb4 < ops/source-ocr.sql > "$out/source-ocr.jsonl"
psql -XAtq -v ON_ERROR_STOP=1 -f ops/target-ocr.sql > "$out/target-ocr.jsonl"
python3 ops/verify-ocr.py "$out/source-ocr.jsonl" "$out/target-ocr.jsonl" --volume "$DEMETER_OCR_ROOT"
```

`verify-ocr.py` 用于首次切换前。按租户和任务核对公开与内部标识、版本、尝试、错误码、文件属性、说明和原键摘要、重试归属，逐位比较候选及其空值，金额按分。检查旧合并与收款键绑定同一张单，核对原图的文件名、大小及 SHA-256。两侧都未保留候选原序的情况仍须以独立备份与旧客户端留存记录核实。若有活租约、清理中断、漏图、多图、错挂、错序或任何非零退出码，停止切换并查明原因。另行核实时间、原文件名、原始卷和人工未决命令。

完成清点后，用卷属主执行 [README 的绑定步骤](../README.md#ocr-与-worker)。从旧系统首次导入已有对象、尚无标识时才加 `--verified-existing`。已绑定卷禁止覆盖标识，恢复时直接比对原标识。四角色启动时都校验。启用任何删除操作前核对共享挂载、探针 `/ready`、`/ready/ocr` 和监控。新端一旦产生业务写入，旧库不再具有相同清单，补录键也超出旧库的数字序号范围，转入下文的增量处置。

两项离线比较仅需 Python 3.10+ 标准库。账本清单中的原键仅输出 SHA-256 摘要，按操作、租户、账单和流水双向比较，核对版本、金额、实收、状态、日期、删除标记、付款方式及建单、收款、冲正原键。即使新库两处一起填错也会与来源不符。空文件、截断、重复、错挂、缺失和差异均以非零状态退出。确无账单时需另行确认两侧为空。禁止由目标清单生成来源清单。清单不比较不同语言的请求指纹，不能替代未决命令原文、编辑和恢复快照、身份和其他字段的核对。所有异常查询须为零行，所有差异和未决请求必须处置后才能开写。

## 冷备与恢复演练

在仓库根目录运行 `cd backend-rust && scripts/sandbox.sh restore`。脚本仅使用随机端口的临时实例。写入合成身份、撤销会话、原单、流水、冲正、命令、审计、候选和 PNG，关闭数据库，将数据库和卷复制到备份目录，再恢复到另一个目录，启动恢复副本、执行 Flyway validate 和 [只读 SQL](reconcile.sql)。检查账单 10000 分、两笔收款合计 7001 分、冲正 4000 分、净收 3001 分、待收 6999 分，版本 3，原图摘要、候选顺序和身份关联一致。临时实例退出后清理。

可选的双库核对演练在 `backend-rust/` 运行 `DEMETER_TEST_MYSQL=1 scripts/sandbox.sh restore`。先在本机准备 Bash、GNU sort、Docker 和 [测试脚本](../tests/mysql-source.sh) 指定摘要的 MySQL 8.4 镜像。脚本禁止拉取镜像，临时容器关闭网络，不挂载宿主目录。用旧库 SQL 迁移创建合成表和数据，在只读事务执行来源清单查询。备份前将 MySQL 的 4 条记录同预期样本、PostgreSQL 输出分别核对，恢复后再以同一预期样本核对 PostgreSQL 副本。这里验证的是查询和双向比对，未运行 Java 类迁移，不代替旧应用升级验证。管理员冲正的目标键及归属另由 PostgreSQL 管理台并发测试覆盖。

正式环境应在写入与异步作业暂停后记录同一恢复点，旧 MySQL 备份包含一致性快照与日志位置，新 PostgreSQL 保存基准备份和连续 WAL，卷使用一致性快照。加密异地保存，恢复密钥分开管理。只能在数据库已正常停止时直接复制完整 PGDATA，含外置表空间和 WAL，恢复使用相同大版本、平台和合适的属主权限。在线备份采用数据库支持的工具。先恢复到隔离地址，禁止外联和 Worker 启动，核对实际 RPO、RTO 与校验和。目标机器还须验证加密卷、PITR、跨主机恢复、定时备份和告警接收。

## 停写、放行与回退

- [ ] 关闭旧入口写请求，暂停管理写、定时清理和 Worker，排空连接，确认无未决事务或外部调用。记录最后一笔写和原图清单，做停写快照。
- [ ] 负责人导出并在独立库导入。先按上节完成双向清单比较，再用只读账号运行 `psql -X -v ON_ERROR_STOP=1 -f ops/reconcile.sql`，从受保护的连接配置选择目标。按租户和删除状态逐单比对总分、实收、冲正、待收、状态、版本和键，同时核对身份、序列、原图、候选和未完成命令。异常行必须为零，差异必须解释并签字。
- [ ] 保存新库初始快照，确认所有进程的角色、迁移版本、私有探针、证书、卷、时钟和日志脱敏。旧入口保持停写，目标也保持禁止写入，先完成只读检查。
- [ ] 只把原 HTTPS 业务入口一次改向新 API。确认真实微信重新登录映射正确，取得放行确认后开放写入、恢复 Worker 与维护。记录第一笔业务写的时间和对象，监控 401、409、429、5xx、锁等待、任务积压与账本告警。保留旧系统只读。
- [ ] **首次业务写入前**，确认没有新业务副作用、异步结果或未决提交后，可保持停写并将入口切回旧端，复核后恢复旧作业与写入。
- [ ] **首次业务写入后或提交结果不明**，立即停两侧写和异步作业，先保全新库、WAL、原图及审计。对照切换快照列出新增身份、命令、单据、版本、收款、冲正、任务与候选，逐笔按分核对和去重。优先修复新端。如需回切，负责人批准后离线回补并复核所有增量和未完成请求，只允许一个系统重新可写。禁止直接用旧快照覆盖新账。
