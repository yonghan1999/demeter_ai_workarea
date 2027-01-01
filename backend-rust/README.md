# Demeter Rust 单体

一个 Cargo 包，业务程序为 `demeter`。小型部署使用[单进程部署说明](ops/SINGLE.md)，由 Rust 在同一进程执行 API、OCR Worker 和维护任务，另一个容器运行 PostgreSQL。可选的只读管理台也运行在该进程内，启用时增加一个 NGINX 容器分发原端口的请求。单独运行各角色的配置仍然可用。Java 用于协议对照，旧 MySQL 仅在一次性迁移中使用。

## 在本地跑通账务流程

使用普通用户、稳定版 Rust（edition 2024，建议 1.88 或更新）、PostgreSQL 16+ 的 `initdb`、`postgres`、`pg_ctl`、带 PostgreSQL 驱动的 Flyway CLI 11、JDK 17 和 Python 3.10+。把这些命令放在 PATH 中。开发脚本每次启动新的本机 PostgreSQL 实例，用随机端口和临时账号，自动迁移、校验，退出后删除自己的临时目录。数据库目录在 `target/`，仅限合成数据。无需 Docker。

从仓库根目录运行，8 GB 机器建议限制编译并行度。

```sh
cd backend-rust
export CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0
cargo build --locked
scripts/sandbox.sh run
```

业务地址默认为 `127.0.0.1:3100`，管理地址为 `127.0.0.1:3101`。本地替身使用合成 code 作为身份标记，重复的 code 对应相同账号，`rejected` 模拟微信拒绝。另开终端运行以下命令，预期最后输出 `reversed 100.0`。示例只在内存保留临时令牌，重复执行会重放同一组操作。结束后在第一个终端按 Ctrl+C。

```sh
curl -fsS http://127.0.0.1:3101/health
curl -fsS http://127.0.0.1:3101/ready
curl -fsS http://127.0.0.1:3101/ready/ocr
python3 - <<'PY'
import json
from urllib.request import Request, urlopen

headers = {"Content-Type": "application/json"}
def call(path, data=None, key=None):
    req = Request("http://127.0.0.1:3100/api/v1" + path,
                  json.dumps(data).encode() if data is not None else None,
                  headers=headers)
    if key:
        req.add_header("Idempotency-Key", key)
    with urlopen(req) as response:
        return json.load(response)

login = call("/auth/wechat/login", {"code": "demo"})
headers["Authorization"] = "Bearer " + login["accessToken"]
bill = call("/bills", {"shipper": "合成车队", "from": "成都", "to": "武汉",
                       "date": "2025-01-01", "amount": 100, "status": "unpaid"}, "demo-create")
ledger = f"/bills/{bill['id']}/payments"
pay = {"amount": 30, "method": "cash"}
receipt = call(ledger, pay, "demo-pay")
assert call(ledger, pay, "demo-pay")["id"] == receipt["id"]
call(f"{ledger}/{receipt['id']}/reversal", {"reason": "演练"}, "demo-reverse")
print(call(ledger)["content"][0]["status"], call(f"/bills/{bill['id']}")["outstandingAmount"])
PY
```

## 接口与协议

统一前缀 `/api/v1`。JSON 请求使用 `Content-Type: application/json`。登录后携带 `Authorization: Bearer …`。以下账务写操作均要求 `Idempotency-Key`，同一租户、同一操作下重试必须复用首次的键和请求。

| 方法 | 路径 | 行为 |
| --- | --- | --- |
| POST | `/auth/wechat/login` | 接收 code 和可选 displayName，返回 accessToken、tokenType、expiresAt 和 user |
| POST | `/auth/logout` | 撤销当前会话，重复注销返回 ok |
| GET | `/users/me` | 返回数字 id、字符串 tenantId 和 displayName |
| PUT | `/users/me/nickname` | displayName 去首尾空格，1–120 个 UTF-16 单元，未变化时不重复审计 |
| DELETE | `/bills/{id}` | 可选查询参数 reason，软删除 |
| POST | `/bills/batch-delete` | ids 最多 100 个，可选 reason，整批提交 |
| POST | `/bills/{id}/restore` | reason 必填，恢复已删除账单 |
| GET | `/bills/shipper-suggestions` | 可选 keyword，limit 默认 3 |
| GET | `/bills/search-suggestions` | keyword 必填，先托运人后路线，limit 默认 6 |
| POST | `/bills/resolve-shipper` | 传 name，返回 value 和 exists，无写入 |
| POST | `/bills` | 仅建未收款账单，201、Location、ETag |
| GET | `/bills` | 默认 page=0、size=50、sort=date,desc，支持小程序 size=100 |
| GET | `/bills/{id}` | 账单、实时余额、状态与 ETag |
| PUT | `/bills/{id}` | 完整编辑，要求 If-Match，成功返回新 ETag |
| POST | `/bills/{billId}/payments` | 追加收款，201、Location，返回账单余额 |
| GET | `/bills/{billId}/payments` | 默认 page=0、size=20，包含已冲正的原流水 |
| POST | `/bills/{billId}/payments/{paymentId}/reversal` | reason 必填，一笔流水最多冲正一次 |
| POST | `/ocr/tasks` | multipart 的 image 和可选 recognitionHint，要求 Idempotency-Key，202 和 Location |
| GET | `/ocr/tasks` | 摘要按创建时间和 id 倒序，默认每页 20，可选 status 大写枚举 |
| GET | `/ocr/tasks/{id}` | UUID 详情，成功时包含 result.bills 有序数组 |
| POST | `/ocr/tasks/{id}/retry` | 失败、未开始清理且仍在原图保留期内可重试，同键返回任务当前状态 |
| GET | `/ocr/tasks/{id}/image` | 当前租户原图，校验大小与摘要，返回图像字节。过保留期、已开始清理或跨租户均为 404 |

- 页码 0–10000，每页 1–100。账单可按 date、createdAt、updatedAt、amount、shipper、code 升降序排列。流水按 paidAt 降序，两类列表用 id 降序打破平局。支持 keyword、code、shipper、status、tag、startDate、endDate 的交集。按运输日期含首尾，关键字含路线与标签，列表中 % 和 _ 按字面匹配。`status=`、仅含普通空格或制表符的状态等同于省略，全角空格及未知状态返回 400。建议接口沿用 Java 的 LIKE 通配符。总数与分页共用筛选条件。
- 重复参数沿用 Spring 绑定规则。账单和流水的分页、状态、日期及建议数量取首值，字符串按原顺序以逗号连接。日期只接受 YYYY-MM-DD。标签先以原文去重校验 10 个上限，再去首尾空白、去重和排序。账单和流水不支持的筛选返回 400。
- 金额请求范围为 0.01–99999999.99 元，最多两位小数。Rust 以 `Money(i64)` 和 PostgreSQL bigint 保存分，直接解析十进制原文，HTTP 返回元的 JSON 数字。付款方式为 cash、bank_transfer、wechat、alipay、other。账单编号按 UTC+8 当日和租户序列生成。
- 返回 `X-Request-Id`、`Cache-Control: no-store`、`Pragma: no-cache`。错误为 `application/problem+json`。实测旧服务的请求体校验、缺必填头、解析及部分协议错误使用 `about:blank`，请求 ID 在头中。业务与安全错误还提供 code 和 requestId。缺版本返回 428，过期版本或普通键冲突为 409 RESOURCE_CONFLICT。冲正先检查流水归属，父账单不符返回 404，已冲正后修改原因返回 409 RESOURCE_CONFLICT，另一笔有效流水占用同一冲正键返回 409 DATA_CONFLICT。锁竞争返回 409 CONCURRENT_OPERATION，此时应复用原命令重试。429 携带 Retry-After 秒数。
- 非法或过期令牌访问受保护接口返回 401。小程序静默续期后须确认 id 和 tenantId 一致再重试。跨租户资源返回 404。不能直接设收款状态，也不能将金额调低到已收金额以下。

## 事务与模块

`http_v1` 负责路由、请求边界和协议映射，`identity` 负责微信绑定、会话和身份，`billing` 负责账单、收款、冲正和分页。应用层使用 `BusinessChainExecutor` 顺序串接处理器，错误短路。微信外部 I/O 在事务外完成。写入链按已核验身份、输入校验与规范化、锁和重放、业务规则、持久化、幂等记录、审计与结果映射执行。

- 建单先查键，再锁当前租户的 bill_sequences 行并复查。编辑、收款和冲正使用 READ COMMITTED 锁定租户账单行，拿锁后通过独立语句读取未冲正流水的合计。余额和状态随读计算。分页在只读 REPEATABLE READ 事务中取得一致的总数和内容。
- 完整规范化命令包含目标 ID、编辑版本、去重排序后的标签、可选时间、备注等。指纹覆盖命令的稳定序列化，服务端生成的时间和令牌不参与。后续修改指纹格式或编辑快照结构时需要兼容旧记录。跨账单并发撞键时回滚失败方的全部写入，重新读取胜方记录再比较。
- 编辑重试返回当时的账单快照和 ETag。建单重试返回当前账单。收款及冲正重试返回当前流水和当前账单余额。命中重放时不会再次生成流水、版本或审计。业务进程对收款、冲正、命令和审计无更新或删除权限。

- 批量删除对 ID 去重后升序锁行，缺失或越权时整批回滚。软删保留建单键，删除后重试建单返回冲突，恢复后可重放。恢复重试返回原快照。写入在拿到锁后复核会话并持共享锁至提交。unicode-normalization 随程序静态编译，提供 NFKC 全半角标准化，无额外服务。

## 独立数据库与迁移

账单筛选、建议和管理台检索显式使用 PostgreSQL 的 ICU 根排序规则 `pg_catalog."und-x-icu"` 做大小写转换。这样即使数据库默认使用 `C`，全角小写「ａｂｃ」也能匹配「ＡＢＣ」。列表保留字符宽度，托运人解析另做 NFKC 归一化。原有排序、标签精确匹配和幂等键不变。

数据库需使用 UTF-8 并提供上述 ICU 规则。标准 PostgreSQL 16+ 的 ICU 构建通常已包含它。可先执行 `SELECT lower('ＡＢＣ' COLLATE pg_catalog."und-x-icu") = 'ａｂｃ';`，结果应为 true。API 和管理台在启动及就绪检查时验证此行为。若规则缺失，需选择带 ICU 支持的 PostgreSQL 发行版。无需修改数据库默认区域设置、迁移旧表或安装 Rust 侧依赖。

以下为新库权限示例，数据库管理员只需在新的专用实例或数据库中准备一次。用安全的独立渠道为各 LOGIN 角色配置认证，禁止将口令写入脚本或 Git。默认的 public schema 必须存在，业务账号不能创建对象。迁移账号仅拥有 demeter schema。库名和各 LOGIN 名称可调整，授权组名和 schema 名称固定。

```sql
CREATE ROLE demeter_app NOLOGIN;
CREATE ROLE demeter_worker NOLOGIN;
CREATE ROLE demeter_admin NOLOGIN;
CREATE ROLE demeter_maintenance NOLOGIN;
CREATE ROLE demeter_console_runner LOGIN IN ROLE demeter_admin;
CREATE ROLE demeter_maintenance_runner LOGIN IN ROLE demeter_maintenance;
CREATE ROLE demeter_ocr_runner LOGIN IN ROLE demeter_worker;
CREATE ROLE demeter_runner LOGIN IN ROLE demeter_app;
CREATE ROLE demeter_migrator LOGIN;
CREATE DATABASE demeter_rust;
REVOKE ALL ON DATABASE demeter_rust FROM PUBLIC;
GRANT CONNECT ON DATABASE demeter_rust TO demeter_migrator, demeter_app, demeter_worker, demeter_admin, demeter_maintenance;
```

在新库 `demeter_rust` 内另行执行。

```sql
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
CREATE SCHEMA demeter AUTHORIZATION demeter_migrator;
```

在独立迁移进程中注入 FLYWAY_PASSWORD 和需要的数据库信任配置。以下为示例地址，运行前替换为已授权的独立环境。

```sh
export FLYWAY_URL='jdbc:postgresql://db.example.invalid:5432/demeter_rust?sslmode=verify-full'
export FLYWAY_USER=demeter_migrator
scripts/flyway.sh migrate
scripts/flyway.sh validate
```

`db/migration` 从 V1 开始，只追加。迁移前校验，禁止 clean、自动基线和乱序执行。独立 validate 校验历史记录及校验和。健康检查不能代替 Flyway。业务进程不建表、不执行迁移、无历史表写权限。部署流水线须先独立完成迁移和校验。

首次导入见[迁移与核对规则](ops/CUTOVER.md)和[单进程部署说明](ops/SINGLE.md)。迁移工具只对空库执行，保留租户、微信身份、账单、流水和 OCR 关联，校正编号和序列。旧会话不导入。先核清客户端未决命令，保留已结清命令的原键以防重复入账。

## 业务配置与运维

下文按角色分进程说明。`DEMETER_ROLE=single` 共用进程和管理探针，各角色仍使用独立的数据库身份。单进程额外配置、监听地址和权限取舍见 [SINGLE.md](ops/SINGLE.md)。

所有生产角色还需分别注入至少 32 个可见 ASCII 字符的随机 DEMETER_MANAGEMENT_TOKEN，探针客户端使用 Authorization Bearer 头。管理地址必须是独立回环端口。生产配置默认生效，开发替身只限隔离沙箱。API 只接收自身配置。通过密钥管理设施提供 DEMETER_DATABASE_URL、WECHAT_APP_ID、WECHAT_APP_SECRET，禁止输出实际值。连接串形式为 `postgresql://demeter_runner@db.example.invalid:5432/demeter_rust?sslmode=verify-full`，按环境注入认证和信任根。

```sh
cargo build --locked --release
export DEMETER_ENV=production DEMETER_ROLE=api DEMETER_WECHAT=real
export DEMETER_OCR_ROOT=/srv/demeter/images DEMETER_OCR_SHARED=true
export DEMETER_BIND=127.0.0.1:3100 DEMETER_MANAGEMENT=127.0.0.1:3101
./target/release/demeter
```

- 默认生产模式。缺少微信配置、生产选择替身、携带 Flyway 配置、非回环管理地址、远程生产数据库未配置 verify-full、数据库版本或权限检查不合格时拒绝启动。替身仅限 development、回环监听、本地 phase1_sandbox 库同时满足时使用。
- `GET /health` 检查进程，`GET /ready` 检查数据库连通、版本和关键权限，异常返回 503。所有角色通过只读汇总视图核实连续成功的 V1–V8、无失败记录及各角色所需的逐列权限。维护进程另查 cleanup 与 reconcile 各自的最新结果，失败、部分失败或运行超过两小时返回 503。历史失败不阻止维护进程启动和补跑，也不影响 API 的存活判断。探针只在独立回环端口暴露，不应由公网入口转发。业务进程提供 HTTP/1，由受信 HTTPS 入口终止 TLS。日志仅记录安全的请求 ID、路由模板、状态和耗时，不记录查询串、身份凭证、原文或 SQL 参数。
- Axum、Tokio、Serde/serde_json、chrono 随二进制交付。SQLx 使用最多 8 个 PostgreSQL 连接，获取连接超时 4 秒，锁等待 2 秒，语句超时 6 秒。PostgreSQL 需要独立备份、恢复演练、磁盘和连接监控。Flyway CLI 和 JVM 只用于迁移或测试。
- reqwest 使用 rustls，换码只访问微信官方 HTTPS 接口，禁止重定向，连接和总超时分别为 3 秒和 6 秒。需允许访问 api.weixin.qq.com:443，保护代理日志中的敏感参数。getrandom、base64、sha2 使用系统随机源生成 32 字节令牌，仅持久化 SHA-256 摘要。会话有效期 30 天，每账号最多 10 个活跃会话。
- JSON 请求体上限 64 KiB，读取超时 10 秒。登录按直连 IP 每分钟 10 次，其他请求按已验证账号或匿名 IP 每分钟 600 次。限流在单进程内，重启会重置。不信任客户端转发头，反向代理后登录可能共用 IP 配额，应在受信入口配合限流。维护角色清理过期会话。需监控幂等、审计和流水增长量。

## OCR 与 Worker

四个角色使用同一份程序、各自的数据库账号和连接池。专用可读写卷须由相同系统用户访问，使用无符号链接的绝对路径，目录权限 0700，图片和标识文件 0600。独立迁移到 V8 后，先确认所有主机指向同一挂载，再设置 `DEMETER_OCR_SHARED=true`。在首次启动前，用卷属主和目标库只读连接执行一次以下命令。开发沙箱自动完成绑定。

```sh
set -eu
export DEMETER_OCR_ROOT=/srv/demeter/images
volume_id=$(psql -XAtq -v ON_ERROR_STOP=1 -c 'SELECT volume_id FROM demeter.ocr_volume')
python3 scripts/bind-ocr-volume.py "$DEMETER_OCR_ROOT" "$volume_id"
```

新卷应为空，脚本写入 `.demeter-volume`，重复运行仅核对，错配时拒绝覆盖。已有未绑定卷须先停写并逐个核对归属、摘要和清理记录，核对通过后方可加 `--verified-existing`。恢复时连同原标识一起还原，禁止为通过检查给新空目录补写旧标识。运行角色仅有数据库标识的读取权限。所有角色启动时校验标识、私有权限和试写，运行时也比对挂载设备号及 inode。标识无法区分被复制的卷，仍需核对物理挂载和清单。

运行期间请单独监控管理端口的 `GET /ready/ocr`。存储失效会使其返回 503，上传或读取原图返回 `OCR_STORAGE_UNAVAILABLE`。Worker 停止领任务，清理程序停止删图，这两个进程的 `/ready` 也返回 503。API 和管理台的 `/ready` 仍按数据库状态判断，保留账本功能。挂载变更后先核验再重启。开发模式 `run` 只启动 API，`test`、`demo` 和 `reference.sh` 使用回环供应商替身。

在独立进程里注入属于 demeter_worker 组的 DEMETER_DATABASE_URL 和 DASHSCOPE_API_KEY。不要向 API 注入供应商凭据，也不要向 Worker 注入微信凭据。生产示例使用不同的管理端口。

```sh
export DEMETER_ENV=production DEMETER_ROLE=worker DEMETER_MANAGEMENT=127.0.0.1:3102
export DEMETER_OCR_ROOT=/srv/demeter/images DEMETER_OCR_SHARED=true DEMETER_OCR_PROVIDER=qwen
./target/release/demeter
```

- 上传先鉴权后读取，multipart 上限 11 MiB、60 秒，账号每分钟上传 20 次、重试 10 次。上传和原图读取共用四个并发名额。Axum 和 imagesize 校验 JPEG、PNG、WebP、HEIC、HEIF 类型、尺寸及必要数据段，单图最多 10 MiB、单边 12000、4000 万像素，说明最多 500 个 UTF-16 单元。PNG 逐块验 CRC，直接复用已由 SQLx 引入的 crc 库。增加一次线性扫描，无额外服务或部署依赖。检查不包含完整像素解码。uuid 生成公开任务标识。
- PostgreSQL 以 SKIP LOCKED 认领，版本和租约双重校验，租期 25 分钟，识别超时 10 分钟，瞬态故障默认退避 30、60 秒，共 3 次。兼容历史最多 20 次，上限退避 900 秒。每个 Worker 串行处理，供应商 429 或连续 3 次瞬态失败时，该进程暂停领单 60 秒并记录 `ocr_provider_cooldown`。进程在外部调用后崩溃可能产生额外供应商费用。监控最老任务等待时间、失败分类、租约丢失、磁盘和配额。
- Worker 只向 dashscope.aliyuncs.com:443 发送本次图片、当前说明和本租户未删除账单的托运人、起终点及车型候选词。各类去重后至多 100 项，历史任务说明不参与。须评估供应商授权、隐私和成本。无重定向，不持久化原始响应。请求模型 qwen3-vl-plus。文字和行位置在同一次调用中返回，输出上限从 4096 调至 6144 个 token，长页可能增加耗时和用量。结果校验后按原顺序保存最多 100 条，金额走十进制，候选统一为未收。金额或日期不可靠时保留行位并留空，截断的有效结果标为 `incomplete`。纸面合计与趟数仅用于核对。
- 上传同键比较内容摘要、媒体类型和去空格后的说明。失败时删除新对象，提交确认丢失时保留，按孤儿文件宽限期处理。原图路径由租户摘要与 UUID 生成，接口不暴露存储键。原图保留至任务结束后 30 天，清理开始即禁止查看和重试。备份必须包括数据库、原图卷及标识。

### 手写账单核对

先验证 Rust 接口、HTTPS、微信小程序的 request、uploadFile 和 downloadFile 合法域名，再发布依赖这些能力的客户端。原图下载通过 `wx.downloadFile` 在 Authorization 头传递令牌，禁止缓存，关闭、退出或身份变化时释放临时文件。不要配置公开静态文件目录。

- 任务详情的 `result.bills[i].rowBox` 可选，依次为左、上、右、下。以完整原图左上角为原点，横纵各按 0 至 1000 的整数表示。Worker 对模型返回的定位分数 `rowBoxConfidence` 单独设初始门槛 0.85。坐标无效、位置颠倒或两行明显重叠时丢弃相应框，识别截断或纸面趟数不符时整页停用截行。框和定位分数不参与认字评分、查重或入账。
- 核对单笔时，小程序自动下载有定位的原单，在本机按比例显示该区域。点“看整页”可在原图对照位置。关闭弹窗、切换账号或隐藏页面后释放临时文件。历史任务、手动补录、定位缺失、图片方向有歧义或尺寸不足时保留整页入口，不按序号均分图片，不另外生成或保存截图。
- 上线前用不同客户授权的脱敏样张核对每笔在原图上的实际范围，覆盖无表头、换列、空行、漏行、斜拍和跨行记录。分开统计能给出截图的比例、截图中错行或缺字的比例、文字识别准确率和核对时间。模型自报分数不能替代样张验收。
- 列表、详情可传 `?review=true`，额外返回 `review`，含候选数 `candidateCount`、保留状态 `retained`、能否重试 `retryable`、截断提示 `incomplete` 和已建单关联 `booked`。每笔有从 0 开始的 `index` 或手工补录的 `manualId`、`billId`、`deleted`。仅当旧收款键也绑定同一账单时才返回 `payment` 的 `active` 或 `reversed`。余额以当前账本为准。未知列表筛选显式拒绝。
- 首页可拍照、继续任务或手动记账。照上趟记只带人名、路线、车型或货物。识别任务按页加载摘要，仅轮询活动任务，429 按 Retry-After 退避。识别说明默认只用于当页，用户可选择在本机复用。
- 核对页按原序显示，六个字段和整体评分均至少 0.85、内容有效、无重复且页面未截断时才预选。历史与同页相似记录分别核对。可补行、跳过和恢复、按范围填日期并撤销。未入账修改、跳过和未确认命令按账号、租户及任务保存在本机。换设备仅恢复服务端已有记录，清空本地缓存会丢失未提交修改。
- 每次入账只逐笔创建未收账单。已确认的行移出待办，结果不明时冻结原内容、原键。旧版收款先核实已登记或已冲正，未经用户在账本确认不会重发。新收款在账本单独录入实际金额和方式。
- 真机验收步骤见[小程序手写账单检查单](../miniprogram/tests/OCR.md)。

### 批量纠错与语音

「整列对调」在小程序本机处理。AI 预览与语音转写需要先更新 Rust 单进程服务并开启后台任务，沿用 Worker 的百炼客户端和密钥。分进程 API 和关闭任务的实例返回 `OCR_ASSIST_UNAVAILABLE`，不向独立 API 分发模型密钥。无需数据库迁移。

- `POST /api/v1/ocr/tasks/{id}/assist` 复用登录校验，仅允许本租户识别成功的任务。每账号每分钟补充 10 次额度，突发最多 10 次，转写与预览共用。每进程最多 2 个并发请求，模型请求限时 20 秒，不自动重试模型请求。
- 文字请求 `{"kind":"text","text":"始发地和目的地反了"}` 最长 300 个 UTF-16 单元。只将用户说明交给 `qwen-plus`，不附带图片、历史和账单。返回的 `steps` 最多 6 步，空数组表示未能解释。每步可用 `range` 指定从 1 开始的闭区间，省略或为 null 表示当前范围。操作只允许两列互换、同列精确替换、指定列统一赋值。文字值必须出现在原说明中。
- 语音请求为 `kind=voice` 和 `audio` 字段。微信录音最长 10 秒，单声道 MP3，16 kHz、32 kbps。Base64 最多 60 KiB，拒收 URL。使用 [Qwen3-ASR-Flash](https://help.aliyun.com/zh/model-studio/qwen-asr-api-reference) 转写，仅返回 `text` 供用户核对。转写完成后仍须主动请求文字预览。服务端不持久化语音、描述或模型响应，网关和日志也不要采集请求体。
- 上线前核对现有百炼地域、模型权限、额度、费用及数据处理约定。文字按模型用量计费，录音另计语音识别费用。微信后台隐私保护指引应说明麦克风、录音用途和百炼转写。用获准的测试环境及合成数据验证真机授权、隐私弹窗、录音中断、转写及文字建议。
- 预览和应用均在小程序端完成，仅能修改始发地、目的地、托运人、车型或货物。保留原始候选顺序和入账键。应用后仅保存本机草稿，重新检查重复和字段错误，修改项须重新核对。撤销沿用当前页面的历史，退出或入账后不保留。

## 管理台、维护与本地演练

下文的独立管理进程默认仅供内网使用。本项目生产实例经负责人确认，使用[原域名下的只读管理台](ops/SINGLE.md#生产只读管理台)。这项例外只适用于指定的 HTTPS 网关和只读权限，不适用于可操作管理台。

在 `backend-rust/` 执行 `scripts/sandbox.sh demo`，在交互提示中输入新建的临时口令（至少 32 个可见 ASCII 字符，无空格，勿输入真实凭据）。脚本新建数据库与图片卷，分别启动 4 个同版本进程。API 在 3100，管理台在 http://127.0.0.1:3103/admin ，探针分别在 3101、3102、3104、3105。可运行开头的合成示例后在管理台复核。上传只访问本机替身，固定返回两条合成候选。按 Ctrl+C 回收沙箱。

| DEMETER_ROLE | 登录账号所属组 | 对外职责 |
|---|---|---|
| api | demeter_app | 原有 21 个业务方法及原图读取，不加载供应商密钥 |
| worker | demeter_worker | 单进程逐个识别，不开放业务端口 |
| admin | demeter_admin | 27 个管理操作，只绑定回环地址，不挂在公众 API 上 |
| maintenance | demeter_maintenance | 定期清理和只读核账，无业务端口 |

各角色独立进程使用自己的 DEMETER_DATABASE_URL 和探针口令，共用专用卷配置。进程不接收 Flyway 变量。生产管理进程须另注入至少 32 字符的独立随机 DEMETER_ADMIN_ACCESS_TOKEN，显式选择 DEMETER_ADMIN_ACCESS 为 read 或 operate，并设置 DEMETER_ADMIN_SCOPE 为指定公开租户串。授权所有租户须显式指定星号。管理端口仅经受信内网 HTTPS 入口或 VPN 访问，禁止公网转发，独立域名，入口移除不受信代理头，关闭请求体、查询参数和 Cookie 日志。示例为两个单独的进程，启动前分别注入其私有配置。

```sh
export DEMETER_ENV=production DEMETER_OCR_SHARED=true DEMETER_OCR_ROOT=/srv/demeter/images
DEMETER_ROLE=admin DEMETER_BIND=127.0.0.1:3103 DEMETER_MANAGEMENT=127.0.0.1:3104 \
  DEMETER_ADMIN_ACCESS=read DEMETER_ADMIN_SCOPE=example-tenant ./target/release/demeter
```

```sh
export DEMETER_ENV=production DEMETER_OCR_SHARED=true DEMETER_OCR_ROOT=/srv/demeter/images
DEMETER_ROLE=maintenance DEMETER_MANAGEMENT=127.0.0.1:3105 ./target/release/demeter
```

- Askama 在编译时生成 HTML 并转义数据，CSS/JS 同源随程序打包，form_urlencoded 解析重复的批量字段，subtle 用于固定时间比较。无独立前端构建服务。管理员登录每 IP 每分钟 10 次，登录和写操作核对 CSRF。会话 2 小时，数据库只存令牌和授权的摘要，生产 Cookie 限 /admin、Secure、HttpOnly、SameSite=Lax。业务命令要求可操作授权、原因、独立幂等键，按对象所属租户审计。管理台状态变更和撤销与登录、写事务共用租户授权锁。
- 管理台概览分别统计有效、未付、部分支付、已付和含已删除的历史账单。账单按更新时间、收款按付款时间倒序，同时间按 ID 倒序。详情在同一只读快照下列出最近 50 条关联流水和 50 条审计。账单、收款和 OCR 列表每页 30 条，空页保留命中总数。新租户默认使用首个用户的昵称加「的账本」，V7 只补单用户且无名的旧账本。
- 审计展示操作者与冲正原因。批删对排序去重的 ID 集合计算批次号，跨租户管理员操作只在各租户记录本租户的 ID。旧事件只读，缺少冲正原因时关联同租户原冲正记录，缺少批次号时展示本地事件标识。
- 维护启动后先核账再清理，此后约每小时核账，每 6 小时清理。各任务持数据库会话级互斥锁，异常退出释放，下次标记中断记录。维护记录保留 180 天。过期或撤销超过 7 天的两类会话每次各清理最多 1000 条。完成超过 30 天的 OCR 原图先提交清理标记再删除，失败后下次续作。孤儿对象保留至少 2 小时。仅清理符合新格式的对象，单次两类各最多 1000 个。幂等键、审计和账务数据长期保留，避免旧命令再次入账。
- 对账包含软删单，按分核对未冲正净额和收款减冲正的差，检查超收、负余额及到期或租约过期超过 1 小时的识别积压。管理员可查 maintenance_runs。接入日志采集监控 alert、ocr_poll_failed、ocr_lease_lost，另对运行记录过期、任务耗时、磁盘、连接池和探针告警。未连接外部通知系统。
- 每笔收款的原键与命令由提交时的外键校验。切换前应分别从两侧生成清单并用 Python 3.10+ 离线核验，避免只统计行数。
- [手工映射、恢复与切换清单](ops/CUTOVER.md) 和 [只读 SQL](ops/reconcile.sql) 供负责人使用。准备好脚本不会自动切换入口。

## 镜像和 CI

在可信 Linux GNU 构建机执行 `scripts/image.sh`。需稳定 Rust、Docker、ldd、GNU install 和 Python 3。脚本按锁文件构建 release，仅将程序和当前平台必需的动态库放入临时上下文。scratch 镜像按 UID/GID 65532 运行，无 shell 或迁移工具。默认本地标签 demeter-rust:local，DEMETER_IMAGE 可覆盖。供应链检查需包含构建机运行库。部署前挂载属主匹配的独立持久卷，根文件系统只读，使用同网络命名空间的私有代理和探针，默认回环监听不可经普通端口映射访问。CI 见 `../.github/workflows/rust-ci.yml`，串行运行检查及本地构建，不发布镜像。

## 串行验证

在 `backend-rust/` 下依次运行。普通 cargo test 会明确忽略需要专用实例的测试，下一条数据库测试命令单独执行这些用例。

```sh
export CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
python3 -B -m unittest discover -s ops -p '*_test.py'
scripts/sandbox.sh test
scripts/sandbox.sh migration
scripts/sandbox.sh restore
scripts/reference.sh
cd ..
node --test --test-concurrency=1 miniprogram/tests/*.test.js
sh scripts/ai-harness-preflight.sh
sh scripts/ai-harness-verify.sh
git diff --check
```

- `scripts/sandbox.sh test` 使用真实 PostgreSQL 和实际 HTTP 进程。验证权限与就绪状态、身份绑定与会话、租户隔离、精度、版本、重放、冲正、限流和回滚。一个连接持锁并通过 pg_locks 观察两个独立请求都在等待，再释放锁。覆盖 100 元账单上两笔 70 元、同键 30 元、同键 30 与 30.01 元、跨账单撞键和并发冲正。故意让最终审计失败检查回滚，另有丢弃成功响应再重启进程的测试。
- `scripts/sandbox.sh migration` 在新库执行迁移、校验、重复迁移，并确认改变临时副本的校验和会被拒绝。
- `DEMETER_TEST_MYSQL=1 scripts/sandbox.sh restore` 可额外校验旧库导出 SQL，详见[恢复演练](ops/CUTOVER.md)。仅此选项需要 Bash、GNU sort、Docker 和本地缓存的指定 MySQL 镜像，不增加生产依赖。
- `scripts/reference.sh` 从 Git HEAD 的 backend 导出临时构建目录，使用 JDK 17 和 Maven Wrapper 打包 Java 服务，未修改原目录。默认查找 Maven 本地仓库的 H2 2.3.232，非默认路径可设置 H2_JAR。缓存已齐时可传 `--offline`。已有同版本 Java 构建产物时可直接执行 `scripts/sandbox.sh diff`。Java 使用 test 配置、内存 H2 和测试换码，Rust 仍使用真实 PostgreSQL。两套实例仅监听回环地址。
- `tests/diff.py` 逐请求比较 180 个合成场景。动态映射用户、租户、账单、流水和会话，校验时间关联、字段类型、空值省略、状态码、错误文案、Location、ETag、请求追踪和禁缓存。覆盖登录及续期、建单、分页、编辑、收款、冲正、跨租户、重放、退出和错误分支。H2 对照只说明 Java HTTP 行为，不能验证数据库锁。
- 本次仓库与附件缺少 `docs/RUST_MONOLITH_MIGRATION.md`、`docs/samples/rust-api-baseline.json` 和 `docs/samples/rust-ledger-prototype.sql`。无法逐条核对设计文本、原型或回放原 1–52 步。已按需求中给出的第 25、26、29 步语义分别验证旧编辑快照、原创建的当前实体和原收款的当前实体。第 1–24、27–28、30–52 步的原始内容与适用性未知。180 项合成对照独立计数。

详见 [覆盖清单](COVERAGE.md)。对照脚本还需要 Node.js 22+，使用原小程序服务连接 Rust 回环实例测试草稿和筛选导出。管理与维护的覆盖项和差异也列在清单中。自动化检查不覆盖真机、真实微信或生产网络，需要单独记录切换验证结果。
