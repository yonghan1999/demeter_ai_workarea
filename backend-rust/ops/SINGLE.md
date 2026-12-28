# Rust 单进程与 PostgreSQL 单机部署

## 已上线实例的日常操作

部署根目录下有 `release/ops/`、`release/scripts/`、`release/db/`、`release/image.tgz` 和 `state/`。以部署用户在 `release/ops/` 下执行命令。`state/` 存放本机生成的口令和运行配置，目录 0700，文件 0600。不要打印环境、展开 Compose 配置或将状态目录、业务备份、数据库和图片带出服务器。

```sh
docker ps --filter label=com.docker.compose.project=demeter-rust
docker exec demeter-rust-app-1 /demeter probe
```

探针从容器内部带认证检查 `/ready`、`/ready/ocr`。再通过原 HTTPS 域名匿名访问 `/api/v1/users/me`，应返回 401，可用请求编号核对入口。另用授权真机验证微信续期、历史账单和真实识别。避免用生产账本试写。

**已迁移实例不要再执行 `stage`、`transfer.py` 或单独用 `compose.yaml` 更新。** 基础配置只在容器回环地址监听，禁用后台任务且不发布端口。`DEMETER_JOBS_ENABLED=false` 不能阻止 HTTP 写入。正式环境叠加 `compose.live.yaml`，启用任务，将主机 39217 映射至容器 3100。限制可访问该端口的来源，只让可信入口转发业务流量。

### 只更新程序

1. 在与目标架构相同的可信 GNU/Linux 构建机使用 LF 检出，在 `backend-rust/` 下完成测试，执行 `scripts/image.sh --bundle /绝对路径/image.tgz` 和 `sha256sum /绝对路径/image.tgz`。压缩包只含 Dockerfile、程序和动态库。服务器无需 Rust、Jenkins 或常驻 JVM。
2. 确认数据库版本、卷和配置兼容，做好数据库和图片的配套备份。保留旧压缩包和镜像。通过受控渠道上传新包，核对完整 SHA-256 后替换 `release/image.tgz`。镜像标签使用摘要前 16 位，只用于区分版本。
3. 在 `release/ops/` 执行以下命令。它只重建并替换应用，更新期间 API 会短时中断。重新验证探针和 HTTPS。若需要退回且新旧版本读写兼容，换回旧压缩包后重复这一步。

```sh
python3 -B -c 'import release as r; r.build(); r.up(live=True)'
```

有数据库变更时先规划停写和恢复点，更新经过审查的迁移目录及脚本，使用独立迁移身份执行 Flyway migrate 和 validate。运行进程没有迁移权限。不能通过恢复旧库覆盖已产生的新写入。

## 常驻资源与权限

- `DEMETER_ROLE=single` 在两个 Tokio 工作线程上运行 API、串行 OCR Worker 和维护任务。业务、识别和维护分别用 `DEMETER_DATABASE_URL`、`DEMETER_WORKER_DATABASE_URL`、`DEMETER_MAINTENANCE_DATABASE_URL`，指向同一库的不同角色，连接池上限分别为 4、2、2。微信与 OCR 凭据由同一进程持有，任一任务异常退出会使整个应用退出，容器按 `unless-stopped` 策略重启。
- 默认不启用管理台。可选的 `DEMETER_ADMIN_DATABASE_URL` 需独立账号、授权范围、访问级别和单独令牌。`DEMETER_ADMIN_BIND` 仅能使用独立回环端口，连接池上限 2。探针令牌与管理台令牌分开。
- PostgreSQL 16 仅监听容器回环，应用通过共享 Unix 套接字连接。数据库不发布端口。共享缓冲区 64 MB，每个排序或哈希操作的基础工作内存 2 MB，维护 32 MB，自动清理 16 MB，最多 24 个连接，关闭并行查询的额外工作进程。这些参数不限定容器内存峰值。监控高峰内存、连接等待、OCR 队列和磁盘。
- 数据库、套接字和 `demeter-rust-images` 分卷。应用使用 UID 65532 和只读根文件系统。图片卷须与数据库中的标识一致，保留 `.demeter-volume`。禁止对运行项目执行清卷操作。

## 首次从 Java 迁移的记录

仅适用于旧容器和原配置仍存在、Java MySQL V24、目标为空且能停写的环境。脚本按原实例的容器名、MySQL 地址及端口、UTC 时间与卷名校验，迁到其他主机先逐项复核。具体映射、例外和回退条件见 [CUTOVER.md](CUTOVER.md)。

1. 主机使用 Python 3.11+、Docker 和支持 `env_file.format: raw` 的 Compose（已用 2.31 验证）。准备本机 `postgres:16-bookworm`、`mysql:8.4.3` 镜像、根目录下的 `flyway-11.8.2.tgz`（脚本核验固定摘要）及上述目录结构。根目录权限 0700。仅在服务器内提取授权的旧配置。
2. `python3 -B release.py stage` 创建角色、迁移并校验 V1–V8，绑定空卷，在隔离状态启动。`python3 -B transfer.py preflight` 备份旧库、隔离恢复并核对数据，归档原图。确认所有旧写入结果已查清后才可用 `python3 -B transfer.py convert preflight-… --confirmed-settled` 演练转换。历史键保留冲突保护，不自动重放旧命令。旧会话不迁移。
3. 暂停自动部署，停旧 Worker 和 API，核实没有活跃租约、其他写入者和未决请求。执行 `python3 -B transfer.py frozen` 取得最终备份。下列变量分别取自本次冻结和转换打印的目录名，不能使用演练批次。

```sh
python3 -B transfer.py convert "$frozen" --confirmed-settled
python3 -B transfer.py load "$frozen" "$batch"
```

4. `load` 停隔离应用，在空库中以临时角色事务导入，撤销权限，核对身份、账务、序列、审计数量、OCR 和图片摘要，生成 PostgreSQL 备份后恢复隔离运行。确认 `ALL_COMPARISONS_PASSED` 和 `READY_FOR_CUTOVER`。失败时保持入口关闭，先判断是否已提交，严禁重复装载。
5. 确认旧入口已释放，执行 `python3 -B transfer.py live "$frozen" "$batch"`。会再次核对备份、数据库和图片，写入可能开始后即按新库为准。若中断，先检查实际运行版本和增量，禁止直接重放或切回旧库。

## 备份和恢复

冻结目录下的 `mysql.sql` 与 `ocr.tar` 是旧版恢复点。`batch-…/demeter.pgdump`、对应 `images/` 和卷标识是开放写入前的新版恢复点。核验附带的 SHA-256 文件，在隔离的空实例中恢复并核对角色权限、账务、图片摘要及卷标识。`pg_restore --list` 仅验证目录可读，不能替代实际恢复。

切换后要为新增业务另做配套备份。停写并暂停后台清理，备份 PostgreSQL、匹配的图片卷和必要的受保护配置，记录时间和版本，再恢复服务。首次迁移脚本不提供定时或异机备份。同机副本无法覆盖整机丢失的风险。
