# Rekindle Launcher 整合包更新（Rust 版）

> 状态：已完成（`launcher/pack-sync/`，启动器里的 `pack_updates.rs`、`pack_panel.rs`）。
> 分工：**Rust 版只给 Horizon 实例用**（Rust 重写的游戏）；Java 版玩家继续用 SCEX 玩家更新器的
> Python / BAT 脚本。两边不做互通，也不互相约束格式。清单仍是 SCEX 的 `server-manifest.json`
> （Format 2），这样管理员用同一个发布器就能发布。

## 目标

让玩家几乎不用管更新：

1. **点一下**管理员发的 `rekindle://` 链接（或粘贴地址、把 `UPDATE-URL.txt` 拖进启动器）。
2. 之后只管点"开始游戏"：启动前自动更新，玩的时候在后台提前下载下一个版本。

## 玩家能做的

| 在哪 | 做什么 |
|---|---|
| 新建实例 → "从更新源添加" | 粘贴地址（剪贴板里有地址会自动填上），点"创建"：检查地址，按整合包名字命名，建一个 Horizon 实例 |
| 点 `rekindle://add?url=…` 链接 | 打开启动器（已开着就切到前台），同上，地址已填好；玩家确认后点"创建" |
| 把 `UPDATE-URL.txt` 或带 `updateUrl` 的 `server-manifest.json` 拖进启动器 | 同上，地址已填好 |
| 点"开始游戏" | 先更新整合包（进度在开始按钮上）；更新源连不上就提示后照常进游戏；其他失败（清单无效、写不进文件）就停下并说明原因 |
| 游戏运行时 | 后台提前下载新版本到 `.portable-staging/`，下好后提示"下次开始游戏时自动安装" |
| 实例设置 → "整合包更新" | 改地址；看当前版本、最新版本和更新说明；"检查更新"、"立即更新"；整合包和玩家都改过的文件，一键"换成整合包的版本"（玩家的先备份） |
| 命令行 | `instance from-source <地址>`、`instance pack <实例> [--source …] [--check]`、`instance import <UPDATE-URL.txt>` |

只有玩家自己的 Horizon 实例能跟随更新源（游戏主目录和启动器里建的）；Java 实例、Horizon 注册表整合包和
导入的 Java 整合包都由各自的系统管理。

## 同步规则（`rekindle-pack-sync`）

- 地址：实例设置里的地址，否则读实例目录里的 `UPDATE-URL.txt` 等地址文件；公共地址在前，上次成功的优先。
- 下载：先用 `.portable-staging/` 里提前下好的，再试官方源，再试整合包服务器和 `mirrorManifestUrls` 镜像
  （版本和文件表一致才用，按测速排序）；`downloadWorkers` 路并发（1–8），断点续传，服务器繁忙时等一会儿重试。
  每个文件按 SHA-1 校验后整个替换，被替换的先备份到 `.portable-sync-backups/`。
- 本地已有同样内容的文件（改过名的）直接沿用，不重新下载。
- 保留玩家的修改和删除（`preserveLocal*Globs`），`forceSyncGlobs` 强制覆盖；整合包撤下且玩家没改过的文件
  备份后删除；`forceDeleteGlobs`、`cleanup.retiredOfficialMods`、`platformExcludeGlobs`。
- `playerOptions`（默认选项、必选资源包）、`serverList`（新建或把服务器合并到列表最前）。
- 每个实例一把锁；中断后靠恢复日志接着来。

## 链接（`pack_links.rs`）

管理员把整合包地址做成链接发给玩家：

```
rekindle://add?url=<百分号编码的 server-manifest.json 地址>&key=<清单签名公钥>
```

`url` 可以重复（镜像），最多 5 个，只收 `http(s)://`；`key` 是清单签名的公钥（见下文），发布器会直接打印带 key 的链接。链接只负责把地址填进"从更新源添加"，
玩家仍要自己点"创建"，网页不能悄悄加整合包。

- 注册：macOS 在 `packaging/macos/Info.plist`（`CFBundleURLTypes`）；Linux 在菜单项里写
  `MimeType=x-scheme-handler/rekindle`，再用 `xdg-mime` 设为默认；Windows 写
  `HKCU\Software\Classes\rekindle`（安装器总是写，便携版启动时没有或失效才写，卸载时删）。
- 送达：macOS 交给正在运行的启动器（`on_open_urls`）；Windows、Linux 会再启动一个启动器，
  它把链接放进 `<启动器数据>/links/` 后退出（已有窗口时）。持有 `links/window.lock` 的窗口每 0.4 秒取一次。

## 清单签名（`pack-sync/src/sign.rs`）

管理员用 `scex-player-updater` 的 `tools/manifest_sign.py` 生成 Ed25519 密钥，发布器每次发布自动签名。
签名放在清单旁边的 `signatures/<清单字节的 SHA-256>.sig`：

```json
{"format": 1, "signatures": [{"key": "<公钥>", "sig": "<签名>"}]}
```

公钥、签名都是无填充 base64url；签的是 `rekindle-pack-manifest-v1\n` 加清单原始字节。按哈希命名、先于清单
写入，所以玩家和 CDN 缓存都不会拿到对不上的一对，也不用重试。

- 信任：实例目录里的 `.rekindle-pack-keys.json`。链接带了 `key=` 就只信它（第一次添加时清单就必须由它签过）；
  没带就信第一次拿到的已签名清单的密钥。改了实例的更新地址，信任清空重来。
- 之后清单没签名、或者签的不是信任的密钥，就拒绝更新（文件不动，提示联系管理员），不会当成"连不上"糊弄过去。
- 换密钥：管理员一段时间内新旧两把一起签，实例在验证旧钥的同时记住新钥；之后只用新钥。
- 从没签过名的整合包照常能用，"整合包更新"里显示"未签名"。
- 镜像不需要被信任：文件按已验证清单里的 SHA-1 校验。

## 还没做

- 私钥丢了只能让玩家重新点新链接；可以预先生成一把备用密钥，平时和主钥一起签。
