# Rekindle Launcher 接入 SCEX 玩家更新器（Rust 版）规划

> 状态：**第一、二阶段已完成**（`launcher/pack-sync/`）。第二阶段加上了：接管已有文件、`forceDeleteGlobs`
> （跳过 `mods/`）、`cleanup.retiredOfficialMods`、`playerOptions`（默认选项与必选资源包）、`serverList`
> （新建或优先合并 `servers.dat`）、三项清理（Connector 缓存、启动器修复索引、重复模组）、并发下载
> （`downloadWorkers`）、断点续传（与脚本版同名的 `.portable-part-*` 文件，可互相续传）、服务繁忙重试、
> `mirrorManifestUrls` 镜像（先核对同一版本与文件表，再按测速排序）、"从更新源添加"（新建实例对话框和
> `instance from-source`）、导入其他启动器实例时向上三层识别 `_updater/UPDATE-URL.txt`。
> 已和 Python 脚本版交替同步验证过：同一组旧文件下两边结果逐文件一致（含备份、`options.txt`、
> `servers.dat`），之后双方都能接着对方的状态继续。依据：`rianfalltwilight-lab/scex-player-updater` 的 `main` 分支和 `scex`
> 分支的 `docs/MANIFEST-SCHEMA.md`（清单 Format 2）；镜像规则取自其 PowerShell 版（`HYBRID_DOWNLOAD_V1`）。

## 目标

玩家在 RKL 里给一个 Java 实例填上更新源地址后，RKL 用 Rust 直接完成同步，不再需要 BAT / Python /
PowerShell 脚本：

- 点"开始游戏"前自动检查并同步；也可以手动"检查更新"。
- 显示版本号和更新说明。
- 进度显示在开始游戏按钮和进度条上。

## 兼容原则

与现有脚本版**互通**：同一个实例可以今天用 BAT 更新、明天用 RKL 更新，反过来也行。

- 读取同一份 `server-manifest.json`（Format 2），不改服务端、不改发布器。
- 读写同一份 `.portable-sync-state.json`（含 `verified` 快速复检缓存）。
- 被替换的文件照样备份到 `.portable-sync-backups/`，预下载目录沿用 `.portable-staging/`。
- 更新地址读 `UPDATE-URL.txt` 等同一组地址文件（多行、按上次成功地址排序）。也可以只存在 RKL 的实例设置里。
- 规则语义与脚本版一致：
  - `preserveLocal*Globs`、`forceSyncGlobs`、`forceDeleteGlobs`（自动跳过 `mods/*`）
  - `platformExcludeGlobs`、`additiveDirs`、`adoptExistingFiles`
  - `cleanup.retiredOfficialMods`：大小和 SHA-1 都一致才删
  - 已被清单撤下、且玩家没改过的旧官方文件：备份后删除
- 打印给玩家的地址照样掩码首段令牌（`mask_url`）。

**不移植**的部分：

- 发布器、下载服务、S3 发布
- PowerShell 自助修复
- 写 PCL 全局配置和启动器档案（RKL 自己就是启动器）
- NeoForge client-extra 修补（RKL 自己安装加载器，先观察是否还需要）

## 结构

新建 `launcher/pack-sync/`（crate 名 `rekindle-pack-sync`）。它是启动器工作区的成员，与 `launcher/scenery`
同级，只依赖平台层和现有依赖：`sha1`、`sha2`、`reqwest`/`ureq`、`serde_json`、`ring`。不碰引擎层，界面放在
`launcher/src/`。

| 模块 | 内容 |
|---|---|
| `manifest.rs` | Format 2 的类型与校验：路径安全、40 位 SHA-1、去重、同一文件同时"安装 + 删除"即报错 |
| `paths.rs` | `safe_rel`、`join_safe`：只检查**实例目录以下**的链接；实例根目录先解析成真实路径，不因 macOS 的 `/var`、Silverblue 的 `/home` 这类系统链接拒绝（脚本版 `no_links` 的教训） |
| `state.rs` | `.portable-sync-state.json` 读写（原子写）、`verified` 缓存（size + mtime_ns + sha1） |
| `plan.rs` | 纯函数：清单 + 状态 + 本地文件 → 要下载 / 保留 / 备份删除 / 强制覆盖的列表。不做 IO，单元测试全放这里 |
| `fetch.rs` | 下载：先试官方源（`downloads[]`、`url`，只认 Modrinth/CurseForge 的 HTTPS 主机），再试整合包服务器（含 `downloadPath: blobs/<sha256>`），再试 `mirrorManifestUrls` 镜像（先比对 packId、版本、文件表）；断点续传（Range）；`downloadWorkers` 路并发；低速换源 |
| `install.rs` | 临时文件校验通过后在同一卷原子替换；先备份旧文件；Windows 文件被占用时重试；恢复日志（中断后下次能续上） |
| `options.rs` | `playerOptions` 写 `options.txt`；`serverList` 合并 `servers.dat`（只需一个很小的 NBT 读写，自己写在 crate 里） |
| `lib.rs` | `sync(instance_dir, urls, progress) -> Report`、`check(...) -> Available`；每个实例一把锁，防止和脚本版同时运行 |

## 启动器里的接入点

1. **实例设置**：Java 实例的设置页加"整合包更新源"一行，可以填地址、立即检查、查看更新说明。地址存进实例的
   `Meta`（新增 `pack_source`），同时兼容实例目录里已有的 `UPDATE-URL.txt`。
2. **开始游戏前**：`launcher_play.rs` 的 `start_java` 在 `backend::java_game` 之前插一步"正在同步整合包…"，
   照抄 Horizon 实例"正在更新注册表模组…"的做法（`play_step::say`）。按钮的燃烧进度条显示下载进度。
   - 离线或源不可用时提示后照常启动。
   - 清单无效、路径越界或校验失败时，停下并说明原因。
3. **新建实例**：在"导入整合包…"旁加"从更新源添加"。粘贴地址后读清单，按 `minecraftVersion` 和
   `loader` 建 Java 实例（RKL 现有的 NeoForge/Forge/Fabric 安装），然后做第一次同步。
4. **识别旧实例**：导入其他启动器的实例时，发现目录里有 `_updater/` 和 `UPDATE-URL.txt`，就自动带上更新源。
5. **命令行**：`horizon-launcher pack sync <实例>`、`pack check <实例>`，方便服务器管理员和 Agent 测试。
6. **文字**：全部走 `tr()`，中文写进 `lang/zh.json`（机器翻译不标记为已审）。

## 安全

- **清单签名（建议做）**：脚本版的清单没有签名，示例还默认用 HTTP。在同一网络里能劫持流量的人，可以把
  jar 和清单里的 SHA-1 一起换掉。
  - 方案：发布器给 `server-manifest.json` 加 Ed25519 签名（`server-manifest.json.sig`），RKL 用 `ring`
    校验，`horizon-release-sign` 已经有同样的做法。
  - 公钥写在地址文件或实例设置里，首次添加时确认。
  - 过渡期：没有签名的源仍可用，但 HTTP 地址会显示警告。
- 下载大小以清单为准，超出就中止；同一路径大小写冲突时拒绝。
- 只删"状态里记录过、哈希没变过"的官方文件，以及 `retiredOfficialMods` 精确匹配的文件，删前一律备份。

## 分阶段（每个 PR 不超过约 3000 行）

| 阶段 | 内容 | 估计 |
|---|---|---|
| P1 核心同步 | 清单与路径、状态互通、计划、下载（服务器 + 官方源，单线程，带重试）、原子安装与备份、撤下文件删除、开始游戏前同步、实例设置填地址、命令行 | ~1800 行 |
| P2 规则补全 | 保留 / 强制 / 平台排除 / 只增目录 / 接管已有文件、`retiredOfficialMods`、`playerOptions`、`servers.dat`、并发下载、断点续传、镜像测速换源、恢复日志、"从更新源添加"、识别旧实例 | ~1600 行 |
| P3 体验与安全 | 游戏中后台预下载（`.portable-staging`，下次启动前应用）、清单签名（发布器 + RKL 两边）、更新说明分组展示、通知 | ~1000 行 + 发布器改动 |

## 测试

- `plan.rs` 纯函数单测：新装、升级、撤下、玩家改过、玩家删过、强制覆盖、强制删除、平台排除、大小写冲突。
- 本机 HTTP 夹具（标准库 `TcpListener`，随机端口）：
  - 断点续传、哈希不符时换源、坏清单拒绝
  - 中途断电后能续上（恢复日志）
- 互通测试（开发工具，放在 `tools/`）：
  1. Python 脚本版同步一次。
  2. RKL 版用同一个状态文件再同步。
  3. 两次的结果和备份应该一致。

## 需要你决定的

1. P3 的清单签名要不要做？做的话，发布器那边也要改（`scex-player-updater` 仓库）。
2. 开始游戏前是**自动**同步，还是先问"有新版本，现在更新吗"？
3. 更新源地址里的令牌算不算机密？如果算，就存进系统钥匙串，不写明文。
4. 是否保持和 BAT 版互通？保持的话，状态文件格式就锁定为 Format 2 的现状。
